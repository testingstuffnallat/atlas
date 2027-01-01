#!/usr/bin/env python3
"""Extract the authored intact/exploded Aurora, UV materials and north-up previews.

Static albedo previews use game meshes, scene transforms and material references.
No game animation, fire, particles, emissive/bump shaders or web imagery is used.
"""

import argparse, hashlib, json, math, shutil, struct, re
from pathlib import Path
import numpy as np
from PIL import Image
from extract_encyclopedia_prefabs import index, source_links, prefab_dependencies
from extract_aurora_shape import local_matrix
from extract_model_textures import material_bindings
from model_bundle_cache import BundleCache, TextureCache, shared_model_cache
from game_layout import bundle_dir
from addressables_catalog import load_game
from fs_utils import ensure_dir

EXPLODED = {
    "starship_exploded_exterior",
    "starship_exploded_interior_01",
    "starship_exploded_interior_02",
    "starship_exploded_interior_03",
    "starship_exploded_interior_04",
    "starship_exploded_interior_05",
    "starship_exploded_interior_07",
    "starship_exploded_interior_08",
    "starship_exploded_interior_plate",
    "hull",
}


def geometry(folder, links, state, output):
    assets = index(folder)
    transforms = {}
    go_transform = {}
    renderers = {}
    filters = []
    for ident, name, kind, src, path in assets:
        if kind not in ("Transform", "MeshFilter", "MeshRenderer") or not path:
            continue
        doc = json.loads(path.read_text(encoding="utf-8-sig"))
        if kind == "Transform":
            transforms[src, ident] = doc
            go_transform[src, doc["m_GameObject"]["m_PathID"]] = ident
        elif kind == "MeshRenderer":
            renderers[src, doc["m_GameObject"]["m_PathID"]] = doc
        else:
            filters.append((src, doc))
    files = json.loads((folder / "mesh-index.json").read_text(encoding="utf-8-sig"))
    vertices = []
    triangles = []
    surface = []
    selected = []
    wanted = EXPLODED if state == "exploded" else {"starship_crashed"}
    for src, doc in filters:
        ref = doc["m_Mesh"]
        name = ref.get("Name", "")
        if name not in wanted:
            continue
        go = doc["m_GameObject"]["m_PathID"]
        tid = go_transform[src, go]
        matrix = np.eye(4)
        chain = []
        while tid:
            transform = transforms[src, tid]
            chain.append(transform["m_GameObject"].get("Name", ""))
            matrix = local_matrix(transform) @ matrix
            tid = transform["m_Father"]["m_PathID"]
        if "Aurora" not in chain:
            continue
        target = src if not ref["m_FileID"] else links.get((src, ref["m_FileID"]))
        mesh = Path(files.get(str(target) + "|" + str(ref["m_PathID"]), "/missing"))
        if not mesh.is_file():
            raise ValueError("Aurora mesh unavailable: " + name)
        materials = renderers[src, go].get("m_Materials", [])
        points = []
        uv = []
        submesh = -1
        base = len(vertices)
        for line in mesh.read_text(encoding="utf-8-sig").splitlines():
            parts = line.split()
            if not parts:
                continue
            if parts[0] == "v":
                x, y, z = map(float, parts[1:4])
                points.append((matrix @ [-x, y, z, 1])[:3].tolist())
            elif parts[0] == "vt":
                uv.append(list(map(float, parts[1:3])))
            elif parts[0] == "g":
                match = re.fullmatch(re.escape(name) + r"_(\d+)", parts[1])
                submesh = int(match[1]) if match else 0
            elif parts[0] == "f":
                ids = [p.split("/") for p in parts[1:]]
                for j in range(1, len(ids) - 1):
                    corners = [ids[k] for k in [0, j + 1, j]]
                    triangles.append([base + int(c[0]) - 1 for c in corners])
                    surface.append(
                        dict(
                            uv=[
                                uv[int(c[1]) - 1] if len(c) > 1 and c[1] else [0.0, 0.0]
                                for c in corners
                            ],
                            material=materials[min(max(0, submesh), len(materials) - 1)]
                            if materials
                            else None,
                            source=src,
                        )
                    )
        vertices.extend(points)
        selected.append(name)
    if set(selected) != wanted or len(selected) != len(wanted):
        raise ValueError(f"Missing/duplicate Aurora geometry: {state}: {selected}")
    vertices = np.asarray(vertices, dtype=np.float32)
    triangles = np.asarray(triangles, dtype=np.uint32)
    normals = np.zeros_like(vertices)
    faces = vertices[triangles]
    cross = np.cross(faces[:, 1] - faces[:, 0], faces[:, 2] - faces[:, 0])
    for k in range(3):
        np.add.at(normals, triangles[:, k], cross)
    normals /= np.maximum(np.linalg.norm(normals, axis=1, keepdims=True), 1e-10)
    bounds = [*vertices.min(axis=0).tolist(), *vertices.max(axis=0).tolist()]
    output.write_bytes(
        b"ATLAS3D1"
        + struct.pack("<II6f", len(vertices), triangles.size, *bounds)
        + np.concatenate([vertices, normals], axis=1).astype("<f4").tobytes()
        + triangles.astype("<u4").tobytes()
    )
    binding = material_bindings(assets, links, surface, output)
    return vertices, triangles, binding, bounds


def preview(
    vertices,
    triangles,
    binding,
    folder,
    output,
    bounds,
    canvas=None,
    finish=True,
    pass_kind="all",
    step=0.5,
):
    # Highest visible triangle wins. Raster UVs in world X/Z, not a flat decal.
    width = math.ceil((bounds[3] - bounds[0]) / step)
    height = math.ceil((bounds[5] - bounds[2]) / step)
    if width > 8192 or height > 8192:
        raise ValueError("Aurora preview exceeds budget")
    if canvas is None:
        pixels = np.zeros((height, width, 4), dtype=np.uint8)
        depth = np.full((height, width), -np.inf, dtype=np.float32)
    else:
        pixels, depth = canvas
    if pass_kind == "all":
        preview(
            vertices,
            triangles,
            binding,
            folder,
            output,
            bounds,
            canvas=(pixels, depth),
            finish=False,
            pass_kind="opaque",
            step=step,
        )
        return preview(
            vertices,
            triangles,
            binding,
            folder,
            output,
            bounds,
            canvas=(pixels, depth),
            finish=finish,
            pass_kind="blend",
            step=step,
        )
    textures = {}
    uv = np.asarray(binding["uv"], dtype=np.float32).reshape((-1, 3, 2))
    face_material = np.empty(len(triangles), dtype=np.int32)
    for batch in binding["batches"]:
        face_material[batch["start"] // 3 : (batch["start"] + batch["count"]) // 3] = (
            batch["material"]
        )
    # Reject triangles with no covered pixel centres in vectorised batches. Dense
    # facility detail often projects below one pixel; do not allocate tiny grids for it.
    xyz = vertices[triangles]
    screens = np.stack(
        [(xyz[:, :, 0] - bounds[0]) / step, (bounds[5] - xyz[:, :, 2]) / step], axis=2
    )
    lows = np.maximum(np.ceil(screens.min(axis=1) - 0.5).astype(int), 0)
    highs = np.minimum(
        np.floor(screens.max(axis=1) - 0.5).astype(int), [width - 1, height - 1]
    )
    ab = screens[:, 1] - screens[:, 0]
    ac = screens[:, 2] - screens[:, 0]
    denom = ab[:, 0] * ac[:, 1] - ab[:, 1] * ac[:, 0]
    active = np.flatnonzero(np.all(highs >= lows, axis=1) & (np.abs(denom) > 1e-8))
    alpha_modes = np.array([m.get("alpha_mode", 0) for m in binding["materials"]])
    blend_faces = alpha_modes[face_material] == 2
    active = active[
        blend_faces[active] if pass_kind == "blend" else ~blend_faces[active]
    ]
    from model_materials import technical_surface

    visible = np.array(
        [
            not m.get("hidden", False)
            and not technical_surface(
                m.get("material_name", ""), m.get("shader_name", "")
            )
            for m in binding["materials"]
        ]
    )
    active = active[visible[face_material[active]]]
    if pass_kind == "blend":
        active = active[np.argsort(xyz[active, :, 1].mean(axis=1), kind="stable")]
    for i in active:
        ids = triangles[i]
        p = xyz[i]
        screen = screens[i]
        lo = lows[i]
        hi = highs[i]
        if np.any(hi < lo):
            continue
        a, b, c = screen
        den = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1])
        if abs(den) < 1e-8:
            continue
        xx, yy = np.meshgrid(
            np.arange(lo[0], hi[0] + 1) + 0.5, np.arange(lo[1], hi[1] + 1) + 0.5
        )
        w0 = ((b[1] - c[1]) * (xx - c[0]) + (c[0] - b[0]) * (yy - c[1])) / den
        w1 = ((c[1] - a[1]) * (xx - c[0]) + (a[0] - c[0]) * (yy - c[1])) / den
        w2 = 1 - w0 - w1
        y = w0 * p[0, 1] + w1 * p[1, 1] + w2 * p[2, 1]
        region = np.s_[lo[1] : hi[1] + 1, lo[0] : hi[0] + 1]
        mask = (
            (w0 >= -1e-6)
            & (w1 >= -1e-6)
            & (w2 >= -1e-6)
            & (y >= depth[region] - 1e-4 if pass_kind == "blend" else y > depth[region])
        )
        if not mask.any():
            continue
        m = binding["materials"][int(face_material[i])]
        colour = np.asarray(m["color"], dtype=np.float32)
        sample = np.ones((*xx.shape, 4), dtype=np.float32)
        if m.get("texture"):
            name = m["texture"]
            if name not in textures:
                textures[name] = np.asarray(Image.open(folder / name).convert("RGBA"))
            image = textures[name]
            coords = (
                w0[..., None] * uv[i, 0]
                + w1[..., None] * uv[i, 1]
                + w2[..., None] * uv[i, 2]
            ) * m.get("scale", [1, 1]) + m.get("offset", [0, 0])
            u = (
                (coords[..., 0] % 1 * image.shape[1])
                .astype(int)
                .clip(0, image.shape[1] - 1)
            )
            v = (
                ((1 - coords[..., 1] % 1) * image.shape[0])
                .astype(int)
                .clip(0, image.shape[0] - 1)
            )
            sample = image[v, u].astype(np.float32) / 255
        sample *= colour
        mode = m.get("alpha_mode", 0)
        if mode == 0:
            sample[..., 3] = (
                1.0  # Opaque texture alpha is often smoothness/specularity.
            )
        elif mode == 1:
            mask &= sample[..., 3] >= m.get("cutoff", 0.5)
            sample[..., 3] = 1.0
        else:
            mask &= sample[..., 3] > 0.001
        if not mask.any():
            continue
        if mode == 2:
            src = np.clip(sample[mask], 0, 1)
            dst = pixels[region][mask].astype(np.float32) / 255
            sa = src[:, 3:4]
            da = dst[:, 3:4]
            alpha = sa + da * (1 - sa)
            # Store straight RGBA so the map/export compositor does not multiply alpha twice.
            rgb = src[:, :3] * sa + dst[:, :3] * da * (1 - sa)
            if m.get("blend_dst") == 1:
                rgb = np.minimum(src[:, :3] * sa + dst[:, :3] * da, 1.0)
            rgb = np.divide(rgb, np.maximum(alpha, 1e-8))
            result = np.concatenate([rgb, alpha], axis=1)
            pixels[region][mask] = np.clip(result * 255, 0, 255).astype(np.uint8)
        else:
            pixels[region][mask] = np.clip(sample[mask] * 255, 0, 255).astype(np.uint8)
        if m.get("depth_write", mode != 2):
            depth[region][mask] = y[mask]
    if finish:
        Image.fromarray(pixels).save(output)
    return dict(
        image=output.name,
        bounds=[
            bounds[0],
            bounds[5] - height * step,
            bounds[0] + width * step,
            bounds[5],
        ],
        metres_per_pixel=step,
        width=width,
        height=height,
    )


def extract(a):
    ensure_dir(a.output, parents=True, exist_ok=True)
    ensure_dir(a.work, parents=True, exist_ok=True)
    catalog = load_game(a.game)
    scene = next(
        p for p in catalog["m_InternalIds"] if p.lower().endswith("/aurora.unity")
    )
    names = prefab_dependencies(catalog, scene)
    primary = [n for n in names if n.startswith("aurora.unity_")]
    shared = shared_model_cache(getattr(a, "model_cache", None))
    cache = BundleCache(
        shared / "bundles" if shared else a.work / "bundles",
        bundle_dir(a.game),
        a.assetstudio,
        a.dotnet,
        a.game / "Managed",
        a.schema_probe,
        canonical=shared is not None,
    )
    cache.prepare(primary)
    view = a.work / "view"
    doc = cache.view(primary, view)
    links = source_links(view, doc)
    textures_folder = a.output / "textures"
    ensure_dir(textures_folder, exist_ok=True)
    models = {}
    for state in ["intact", "exploded"]:
        mesh = a.output / (state + ".bin")
        vertices, triangles, binding, bounds = geometry(view, links, state, mesh)
        if binding["unresolved"] or any(
            m.get("texture_id") and not m.get("texture_source")
            for m in binding["materials"]
        ):
            # Expand dependencies only when shared material records are actually needed.
            cache.prepare(names)
            doc = cache.view(names, view)
            links = source_links(view, doc)
            vertices, triangles, binding, bounds = geometry(view, links, state, mesh)
        if binding["unresolved"] or any(
            m.get("texture_id") and not m.get("texture_source")
            for m in binding["materials"]
        ):
            raise ValueError("Unresolved Aurora material records")
        tex = TextureCache(
            shared / "textures" if shared else a.work / "textures",
            bundle_dir(a.game),
            a.assetstudio,
            a.dotnet,
            a.game / "Managed",
            canonical=shared is not None,
        )
        ids = {m["texture_id"] for m in binding["materials"] if m.get("texture_id")}
        tex.prepare(primary, ids)
        missing = [
            m
            for m in binding["materials"]
            if m.get("texture_id")
            and tex.find(m["texture_id"], m.get("texture_source")) is None
        ]
        if missing:
            tex.prepare(names, ids)
        for material in binding["materials"]:
            if not material.get("texture_id"):
                continue
            path = tex.find(material["texture_id"], material.get("texture_source"))
            if path is None:
                raise ValueError("Missing Aurora texture " + str(material))
            name = hashlib.sha256(path.read_bytes()).hexdigest() + ".png"
            shutil.copy2(path, textures_folder / name)
            material["texture"] = name
        if not any(m.get("texture") for m in binding["materials"]):
            raise ValueError("Aurora has no resolved albedo textures")
        # Never emit (or preview) a classification that discards
        # every sampled fragment of a batch.
        from model_materials import guard_alpha_classification

        guard_alpha_classification(
            binding,
            lambda material: (
                textures_folder / material["texture"]
                if material.get("texture")
                else None
            ),
        )
        (textures_folder / (state + ".json")).write_text(
            json.dumps(binding, separators=(",", ":")), encoding="utf-8"
        )
        projection = preview(
            vertices,
            triangles,
            binding,
            textures_folder,
            a.output / (state + ".png"),
            bounds,
        )
        models[state] = dict(mesh=mesh.name, **projection)
        print(
            json.dumps(
                dict(
                    event="aurora-model",
                    message="Prepared " + state + " Aurora model and textures",
                )
            ),
            flush=True,
        )
    used = {
        m["texture"]
        for state in models
        for m in json.loads(
            (textures_folder / (state + ".json")).read_text(encoding="utf-8-sig")
        )["materials"]
        if m.get("texture")
    }
    for path in textures_folder.glob("*.png"):
        if path.name not in used:
            path.unlink()
    (a.output / "index.json").write_text(
        json.dumps(
            dict(
                schema_version=1,
                states=models,
                source="Authored Aurora scene meshes, transforms and base-colour material textures. Static models; animated effects and game shaders are not simulated.",
            ),
            indent=2,
        ),
        encoding="utf-8",
    )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for key in ["game", "output", "work", "assetstudio", "schema-probe"]:
        p.add_argument("--" + key, type=Path, required=True)
    p.add_argument("--dotnet", default="dotnet")
    p.add_argument("--model-cache", type=Path)
    extract(p.parse_args())
