#!/usr/bin/env python3
"""Build static, world-placed architecture, wrecks, lifepods and props from the selected game.

Prefab roots are replaced by serialized instance transforms, including all parents.
Facilities are grouped by authored prefab paths, never coordinates from a web map.
"""

import argparse, hashlib, json, os, re, shutil, struct
from collections import defaultdict
from pathlib import Path
import numpy as np
from extract_encyclopedia_prefabs import (
    index,
    source_links,
    prefab_dependencies,
    dependency_index,
    build_model,
)
from extract_aurora_models import preview
from model_bundle_cache import BundleCache, TextureCache, shared_model_cache
from game_layout import bundle_dir
from game_world import world_dir
from fs_utils import ensure_dir
from addressables_catalog import catalog_path, load_game
import cache_key
from prefab_dump import prefab_stem


def facility(path):
    p = path.lower()
    stem = Path(p).stem
    if (
        "abandonedbases/" in p
        and "pda" not in p
        and (stem.startswith("abandonedbase") or stem == "deepgrandreefabandonedbase")
    ):
        if "jelly" in stem:
            return "degasi-jellyshroom", "degasi", "Degasi, Jellyshroom"
        if "floatingisland" in stem:
            return "degasi-island", "degasi", "Degasi, Floating Island"
        if "deepgrandreef" in stem:
            return "degasi-deep-grand-reef", "degasi", "Degasi, Deep Grand Reef"
    if not ("/precursor/" in p) or not any(
        "/" + k + "/" in p for k in ["environment", "doodads"]
    ):
        return None
    if any(
        s in p
        for s in [
            "_lights",
            "_light.prefab",
            "waterforcefield",
            "enableglobal",
            "_key",
            "_teleporterterminal",
            "visblocker",
            "waterclip",
        ]
    ):
        return None
    groups = [
        (["lostriverbase/"], "research", "Disease Research Facility"),
        (["lavacastlebase/", "/lavabase/"], "thermal", "Precursor Thermal Plant"),
        (["/gun/", "/tempgun_interiors/"], "gun", "Quarantine Enforcement Platform"),
        (["/prison/"], "prison", "Primary Containment Facility"),
        (["mountainscache/"], "mountains-cache", "Mountains Cache"),
        (["mushroomforestcache/"], "mushroom-cache", "Mushroom Forest Cache"),
        (["cragfieldcache/"], "cragfield-cache", "Crag Field Cache"),
    ]
    if "lavacastle" in stem:
        return "alien-thermal", "alien", "Precursor Thermal Plant"
    if stem == "precursor_gun":
        return "alien-gun", "alien", "Quarantine Enforcement Platform"
    if (
        stem == "precursor_prison"
        or stem.startswith("precursor_prison_")
        or stem.startswith("precursor_pipes_aquarium")
    ):
        return "alien-prison", "alien", "Primary Containment Facility"
    for matches, key, label in groups:
        if any(k in p for k in matches):
            return "alien-" + key, "alien", label
    return None


def model_family(entity, catalog, categories):
    base = facility(entity["prefab"])
    if base and base[1] in categories:
        return base
    path = entity["prefab"].lower()
    stem = Path(path).stem
    kind = catalog.get(entity["id"], {}).get("kind")
    if "wreck" in categories and kind == "LargeWreck":
        return "wreck", "wreck", "Wrecks"
    if "lifepod" in categories and kind == "Lifepod":
        return "lifepod", "lifepod", "Wrecked lifepods"
    if (
        "prop" in categories
        and kind in ("Wreck", "Landmark", "Equipment")
        and any(k in path for k in ["/doodads/", "/environment/"])
    ):
        if not any(
            k in path
            for k in [
                "/aurora/",
                "atmosphere",
                "trigger",
                "waterclip",
                "_lights",
                "sound",
                "/vfx/",
                "occlud",
                "collider",
                "volume",
                "_far.prefab",
                "doors_locked",
                "doors_sealed",
            ]
        ):
            return "prop", "prop", "Static props"
    return None


def instance_matrix(obj, objects, world):
    origin = np.array(world.point(obj, [0, 0, 0], objects))
    m = np.eye(4)
    m[:3, 3] = origin
    for k in range(3):
        axis = [0, 0, 0]
        axis[k] = 1
        m[:3, k] = np.array(world.point(obj, axis, objects)) - origin
    return m


def placements(game, data, targets):
    os.environ["ATLAS_GAME_ROOT"] = str(game)
    import extract_world as world

    meta = json.loads((data / "metadata.json").read_text(encoding="utf-8-sig"))
    seen = set()
    result = []
    sources = {
        meta["sources"][source]
        for _, _, _, entity, source in struct.iter_unpack(
            "<fffII", (data / "objects.bin").read_bytes()
        )
        if meta["types"][entity]["id"] in targets
    }

    def ingest(blob, source):
        objects = world.decode_tree(blob, source)
        if source.startswith("BatchObjectsCache/"):
            batch = [int(v) for v in Path(source).stem.split("-")[-3:]]
            for obj in objects.values():
                if not obj["parent"] and obj["trs"]:
                    _, q, s = obj["trs"]
                    obj["trs"] = (
                        [v * 160 + off for v, off in zip(batch, world.ORIGIN)],
                        q,
                        s,
                    )
        for obj in objects.values():
            if obj["cid"] not in targets or obj["id"] in seen:
                continue
            seen.add(obj["id"])
            result.append(
                dict(
                    id=obj["id"],
                    cid=obj["cid"],
                    matrix=instance_matrix(obj, objects, world),
                    source=source,
                )
            )

    build = world_dir(game)
    for source in sorted(sources):
        blob = (build / source).read_bytes()
        if source.startswith("BatchObjectsCache/"):
            ingest(blob, source)
        else:
            raw, offset = world.msg(blob, 0)
            header = world.fields(raw)
            for _ in range(world.one(header, 2)):
                raw, offset = world.msg(blob, offset)
                f = world.fields(raw)
                for key in [3, 4, 5]:
                    n = world.one(f, key)
                    if n:
                        ingest(blob[offset : offset + n], source)
                    offset += n
            if offset != len(blob):
                raise ValueError("Incomplete world source " + source)
    return result


def group_placements(placed, targets, families=None):
    """Prefab parts are reused between facilities: classify instances by nearby
    authored facility roots, never by a reusable hallway/forcefield's filename alone.
    """
    family = lambda cid: families[cid] if families else facility(targets[cid]["prefab"])
    original = defaultdict(list)
    for p in placed:
        original[p.get("family") or family(p["cid"])].append(p)
    roots = {
        "alien-gun": "precursor_gun",
        "alien-prison": "precursor_prison",
        "alien-thermal": "precursor_lavacastlebase",
    }
    anchors = []
    for group, items in original.items():
        key, category, label = group
        if category != "alien":
            continue
        exact = [
            p
            for p in items
            if prefab_stem(targets[p["cid"]]["prefab"]) == roots.get(key)
        ]
        if not exact and "cache" in key:
            exact = [
                p
                for p in items
                if "teleporter_toprison"
                in prefab_stem(targets[p["cid"]]["prefab"])
            ]
        source = exact or items
        anchor = np.median(np.asarray([p["matrix"][:3, 3] for p in source]), axis=0)
        anchors.append((group, anchor))
    groups = defaultdict(list)
    for p in placed:
        group = p.get("family") or family(p["cid"])
        if group[1] in ("wreck", "lifepod", "prop"):
            cell = np.floor(p["matrix"][:3, 3] / 96).astype(int)
            # Keep projections spatially local and allow geometry streaming by room/tile.
            tile = "-".join(
                ("n" + str(-int(v))) if v < 0 else str(int(v)) for v in cell
            )
            group = (group[0] + "-" + tile, group[1], group[2])
        if group[1] == "alien" and anchors:
            group = min(
                anchors, key=lambda item: np.linalg.norm(p["matrix"][:3, 3] - item[1])
            )[0]
        groups[group].append(p)
    return groups


def placeholder_instances(folder, root):
    """Expand authored nested prefabs; their transform replaces the nested prefab root TRS."""
    from extract_encyclopedia_prefabs import matrix

    transforms = {}
    go_transform = {}
    children = []
    for ident, name, kind, source, path in index(folder):
        if source != root[1] or not path:
            continue
        if kind == "Transform":
            d = json.loads(path.read_text(encoding="utf-8-sig"))
            transforms[ident] = d
            go_transform[int(d["m_GameObject"]["m_PathID"])] = ident
        elif kind == "MonoBehaviour" and name == "PrefabPlaceholder":
            text = path.read_text(encoding="utf-8-sig")
            cid = re.search(r'string prefabClassId = "([^"]+)"', text)
            go = re.search(
                r"PPtr<GameObject> m_GameObject\s+int m_FileID = 0\s+SInt64 m_PathID = (-?\d+)",
                text,
            )
            if cid and go:
                children.append((cid[1], int(go[1])))
    root_tid = go_transform.get(root[0])
    world = {root_tid: np.eye(4)}

    def resolve(tid, seen=()):
        if tid in world:
            return world[tid]
        if tid not in transforms or tid in seen:
            return None
        d = transforms[tid]
        parent = resolve(int(d["m_Father"]["m_PathID"]), (*seen, tid))
        if parent is None:
            return None
        world[tid] = parent @ np.asarray(
            matrix(d["m_LocalPosition"], d["m_LocalRotation"], d["m_LocalScale"])
        )
        return world[tid]

    return [
        (cid, transform)
        for cid, go in children
        if (transform := resolve(go_transform.get(go))) is not None
    ]


def extract(a):
    from shapely import box, union_all

    ensure_dir(a.output, parents=True, exist_ok=True)
    ensure_dir(a.work, parents=True, exist_ok=True)
    meta = json.loads((a.data / "metadata.json").read_text(encoding="utf-8-sig"))
    catalog_labels = json.loads(
        (a.data / "catalog.json").read_text(encoding="utf-8-sig")
    )
    categories = set(a.categories.split(","))
    families = {
        e["id"]: model_family(e, catalog_labels, categories) for e in meta["types"]
    }
    targets = {e["id"]: e for e in meta["types"] if families[e["id"]]}
    if a.prefab_stems:
        wanted = {prefab_stem(stem) for stem in a.prefab_stems.split(",")}
        targets = {
            cid: e
            for cid, e in targets.items()
            if prefab_stem(e["prefab"]) in wanted
        }
    placed = placements(a.game, a.data, targets)
    used = {p["cid"] for p in placed}
    targets = {cid: e for cid, e in targets.items() if cid in used}
    if not targets:
        raise ValueError("No fixed placements found for the selected model categories")
    catalog = load_game(a.game)
    prepared = dependency_index(catalog)
    dependencies = {
        cid: prefab_dependencies(catalog, e["prefab"], prepared)
        for cid, e in targets.items()
    }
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
    cache.prepare({n for names in dependencies.values() for n in names})
    # World metadata contains placed roots only. Nested hulls/fittings live in prefabs.db.
    import extract_world as world_reader

    blob = (a.game / "StreamingAssets/SNUnmanagedData/prefabs.db").read_bytes()
    count = struct.unpack_from("<i", blob)[0]
    offset = 4
    all_types = {}
    for _ in range(count):
        cid, offset = world_reader.msg(blob, offset)
        path, offset = world_reader.msg(blob, offset)
        cid = cid.decode()
        all_types[cid] = dict(id=cid, prefab=path.decode())
    if offset != len(blob):
        raise ValueError("Incomplete prefab database")
    # Template checkpoints key on the producing code closure, the
    # AssetStudio/SchemaProbe binaries and dotnet behind the bundle
    # dumps, and the catalog/prefab-database/Managed inputs -- not a
    # manual template version string.
    template_code = cache_key.payload_digest(
        {
            "code": cache_key.code_digest([Path(__file__)]),
            "assetstudio": cache_key.binary_digest(a.assetstudio),
            "schema_probe": cache_key.binary_digest(a.schema_probe),
            "dotnet": cache_key.dotnet_identity(a.dotnet),
            "catalog": cache_key.file_digest(catalog_path(a.game)),
            "prefabs_db": cache_key.file_digest(
                a.game / "StreamingAssets/SNUnmanagedData/prefabs.db"
            ),
            "managed": cache_key.managed_identity(a.game / "Managed"),
        }
    )
    templates = {}
    omitted = []
    textures = set()
    tex_bundles = set()
    nested = {}
    pending = list(sorted(targets))
    processed = set()
    while pending:
        cid = pending.pop(0)
        if cid in processed:
            continue
        processed.add(cid)
        e = targets[cid]
        folder = a.work / "views" / cid
        refs = cache.view(dependencies[cid], folder, e["prefab"])
        links = source_links(folder, refs)
        root = None
        for ident, name, kind, source, path in index(folder):
            if kind == "MonoBehaviour" and name == "PrefabIdentifier" and path:
                text = path.read_text(encoding="utf-8-sig")
                if f'string classId = "{cid}"' in text:
                    match = re.search(
                        r"PPtr<GameObject> m_GameObject\s+int m_FileID = 0\s+SInt64 m_PathID = (-?\d+)",
                        text,
                    )
                    if match:
                        root = (int(match[1]), source)
                        break
        if root is None:
            omitted.append(dict(prefab=e["prefab"], reason="No serialized prefab root"))
            continue
        nested[cid] = placeholder_instances(folder, root)
        for child, _ in nested[cid]:
            if child not in all_types or child in processed:
                continue
            if catalog_labels.get(child, {}).get("kind") in ("Fauna", "Flora", "Eggs"):
                continue
            if child not in targets:
                targets[child] = all_types[child]
                families[child] = families[cid]
                dependencies[child] = prefab_dependencies(
                    catalog, targets[child]["prefab"], prepared
                )
                missing = set(dependencies[child]) - set(cache.entries)
                if missing:
                    cache.prepare(missing)
            pending.append(child)
        model = a.work / (cid + ".bin")
        checkpoint = a.work / (cid + ".template.json")
        uv_file = a.work / (cid + ".uv.npy")
        fingerprint = cache_key.payload_digest(
            [
                template_code,
                [
                    cache_key.stat_identity(bundle_dir(a.game) / n, n)
                    for n in dependencies[cid]
                ],
            ]
        )
        saved = (
            json.loads(checkpoint.read_text(encoding="utf-8-sig"))
            if checkpoint.is_file()
            else None
        )
        if (
            saved
            and saved.get("fingerprint") == fingerprint
            and model.is_file()
            and uv_file.is_file()
        ):
            appearance = saved["appearance"]
        else:
            appearance = {}
            print(
                json.dumps(
                    dict(
                        event="structure-prefab",
                        message="Reading " + Path(e["prefab"]).stem,
                    )
                ),
                flush=True,
            )
            try:
                result = build_model(
                    folder,
                    folder,
                    Path(e["prefab"]).stem,
                    -1,
                    model,
                    links,
                    appearance,
                    root_override=root,
                )
            except ValueError as error:
                raise ValueError(e["prefab"] + ": " + str(error)) from error
            if not result:
                omitted.append(
                    dict(
                        prefab=e["prefab"],
                        reason="No static renderer mesh (may be a controller/placeholder)",
                    )
                )
                continue
            if appearance.get("unresolved") or any(
                m.get("texture_id") and not m.get("texture_source")
                for m in appearance["materials"]
            ):
                raise ValueError("Unresolved base material references: " + e["prefab"])
            np.save(uv_file, np.asarray(appearance.pop("uv"), dtype=np.float32))
            checkpoint.write_text(
                json.dumps(dict(fingerprint=fingerprint, appearance=appearance)),
                encoding="utf-8",
            )
        templates[cid] = (model, uv_file, appearance)
        textures.update(
            m["texture_id"] for m in appearance["materials"] if m.get("texture_id")
        )
        tex_bundles.update(dependencies[cid])
        print(
            json.dumps(
                dict(
                    event="structure-prefab",
                    message="Prepared " + Path(e["prefab"]).stem,
                )
            ),
            flush=True,
        )
    tex = TextureCache(
        shared / "textures" if shared else a.work / "textures",
        bundle_dir(a.game),
        a.assetstudio,
        a.dotnet,
        a.game / "Managed",
        canonical=shared is not None,
    )
    tex.prepare(tex_bundles, textures)
    output_tex = a.output / "textures"
    ensure_dir(output_tex, exist_ok=True)
    from model_materials import AlphaSampler, guard_alpha_classification

    sampler = AlphaSampler()
    for _, _, appearance in templates.values():
        for material in appearance["materials"]:
            if not material.get("texture_id"):
                continue
            source = tex.find(material["texture_id"], material.get("texture_source"))
            if source is None:
                raise ValueError("Missing base texture " + str(material))
            name = hashlib.sha256(source.read_bytes()).hexdigest() + ".png"
            shutil.copy2(source, output_tex / name)
            material["texture"] = name
    expanded = []

    def expand(p, ancestry=()):
        cid = p["cid"]
        if cid in ancestry or len(ancestry) >= 12:
            return
        if cid in templates:
            expanded.append(p)
        for child, local in nested.get(cid, []):
            if child in targets:
                expand(
                    dict(
                        cid=child,
                        matrix=p["matrix"] @ local,
                        family=p.get("family") or families[cid],
                    ),
                    (*ancestry, cid),
                )

    for p in placed:
        expand(p)
    groups = group_placements(expanded, targets, families)
    models = []

    def template(cid):
        file, uv_file, appearance = templates[cid]
        with file.open("rb") as stream:
            header = stream.read(40)
        nv, ni = struct.unpack_from("<II", header, 8)
        return (
            np.memmap(file, dtype="<f4", mode="r", offset=40, shape=(nv, 6)),
            np.memmap(
                file, dtype="<u4", mode="r", offset=40 + nv * 24, shape=(ni // 3, 3)
            ),
            np.load(uv_file, mmap_mode="r"),
            appearance,
        )

    for (key, category, label), instances in sorted(groups.items()):
        positions = []
        unique = []
        seen = set()
        bounds_min = np.full(3, np.inf)
        bounds_max = np.full(3, -np.inf)
        for placement in instances:
            m = placement["matrix"]
            identity = (placement["cid"], tuple(np.round(m[:3].ravel(), 3)))
            if identity in seen or abs(np.linalg.det(m[:3, :3])) < 1e-10:
                continue
            seen.add(identity)
            unique.append(placement)
            positions.append(m[:3, 3].tolist())
            vertices, _, _, _ = template(placement["cid"])
            world = (m[:3, :3] @ vertices[:, :3].T).T + m[:3, 3]
            bounds_min = np.minimum(bounds_min, world.min(axis=0))
            bounds_max = np.maximum(bounds_max, world.max(axis=0))
            del world
        if not unique:
            continue
        bounds = [*bounds_min.tolist(), *bounds_max.tolist()]
        step = 0.25 if category in ("wreck", "lifepod", "prop") else 0.5
        width = max(1, int(np.ceil((bounds[3] - bounds[0]) / step)))
        height = max(1, int(np.ceil((bounds[5] - bounds[2]) / step)))
        if width > 8192 or height > 8192:
            raise ValueError("Facility projection exceeds budget: " + key)
        canvas = (
            np.zeros((height, width, 4), dtype=np.uint8),
            np.full((height, width), -np.inf, dtype=np.float32),
        )
        hulls = []
        part = 0
        records = []
        points = []
        faces = []
        uv = []
        materials = []
        batches = []
        offset = 0
        face_count = 0
        chunk_positions = []

        def flush():
            nonlocal \
                points, \
                faces, \
                uv, \
                materials, \
                batches, \
                offset, \
                face_count, \
                part, \
                chunk_positions
            if not points:
                return
            vertices = np.vstack(points)
            indices = np.vstack(faces)
            part += 1
            ident = key + "-part-" + str(part)
            mesh = a.output / (ident + ".bin")
            chunk_bounds = [
                *vertices[:, :3].min(axis=0).tolist(),
                *vertices[:, :3].max(axis=0).tolist(),
            ]
            mesh.write_bytes(
                b"ATLAS3D1"
                + struct.pack("<II6f", len(vertices), indices.size, *chunk_bounds)
                + vertices.astype("<f4").tobytes()
                + indices.astype("<u4").tobytes()
            )
            used_materials = sorted({b["material"] for b in batches})
            remap = {old: new for new, old in enumerate(used_materials)}
            # Copy: template material dicts are shared across
            # chunks, and the alpha guard strips authored
            # provenance fields from the copies it emits.
            materials = [dict(materials[i]) for i in used_materials]
            for batch in batches:
                batch["material"] = remap[batch["material"]]
            appearance = dict(
                schema_version=1,
                mesh_sha256=hashlib.sha256(mesh.read_bytes()).hexdigest(),
                uv=np.vstack(uv),
                materials=materials,
                batches=batches,
            )
            # Never emit (or preview) a classification that
            # discards every sampled fragment of a batch.
            guard_alpha_classification(
                appearance,
                lambda material: (
                    output_tex / material["texture"]
                    if material.get("texture")
                    else None
                ),
                sampler,
            )
            uv_name = ident + ".uv.bin"
            appearance["uv"].astype("<f4").tofile(output_tex / uv_name)
            saved = {k: v for k, v in appearance.items() if k != "uv"}
            saved["uv_file"] = uv_name
            (output_tex / (ident + ".json")).write_text(
                json.dumps(saved, separators=(",", ":")), encoding="utf-8"
            )
            projection = preview(
                vertices[:, :3],
                indices,
                appearance,
                output_tex,
                a.output / (key + ".png"),
                bounds,
                canvas=canvas,
                finish=False,
                pass_kind="opaque",
                step=step,
            )
            records.append(
                dict(
                    id=ident,
                    facility=key,
                    category=category,
                    name=label,
                    mesh=mesh.name,
                    positions=list({tuple(p): p for p in chunk_positions}.values()),
                    bounds_xyz=chunk_bounds,
                    **projection,
                )
            )
            points = []
            faces = []
            uv = []
            materials = []
            batches = []
            offset = 0
            face_count = 0
            chunk_positions = []
            print(
                json.dumps(
                    dict(
                        event="structure-model",
                        message=f"Building {label}: chunk {part}",
                    )
                ),
                flush=True,
            )

        for placement in unique:
            vertices, indices, all_uv, appearance = template(placement["cid"])
            m = placement["matrix"]
            normal_matrix = np.linalg.inv(m[:3, :3]).T
            for start in range(0, len(indices), 200000):
                end = min(start + 200000, len(indices))
                if face_count + end - start > 300000:
                    flush()
                source_faces = indices[start:end]
                used, inverse = np.unique(source_faces, return_inverse=True)
                world = vertices[used].copy()
                world[:, :3] = (m[:3, :3] @ world[:, :3].T).T + m[:3, 3]
                world[:, 3:] = (normal_matrix @ world[:, 3:].T).T
                world[:, 3:] /= np.maximum(
                    np.linalg.norm(world[:, 3:], axis=1, keepdims=True), 1e-10
                )
                f = inverse.reshape((-1, 3)).astype(np.uint32)
                coords = np.asarray(all_uv[start * 3 : end * 3]).reshape((-1, 3, 2))
                if np.linalg.det(m[:3, :3]) < 0:
                    f = f[:, [0, 2, 1]]
                    coords = coords[:, [0, 2, 1]]
                chunk_positions.append(m[:3, 3].tolist())
                material_base = len(materials)
                materials.extend(appearance["materials"])
                uv_base = face_count * 3
                uv.append(coords.reshape((-1, 2)).copy())
                points.append(world)
                faces.append(f + offset)
                offset += len(world)
                face_count += end - start
                for batch in appearance["batches"]:
                    lo = max(batch["start"], start * 3)
                    hi = min(batch["start"] + batch["count"], end * 3)
                    if hi > lo:
                        batches.append(
                            dict(
                                start=uv_base + lo - start * 3,
                                count=hi - lo,
                                material=batch["material"] + material_base,
                            )
                        )
        flush()
        # Transparent batches composite after every chunk's opaque depth has been established.
        for record in sorted(
            records, key=lambda r: (r["bounds_xyz"][1] + r["bounds_xyz"][4]) * 0.5
        ):
            mesh = a.output / record["mesh"]
            raw = mesh.open("rb").read(40)
            nv, ni = struct.unpack_from("<II", raw, 8)
            vertices = np.memmap(mesh, dtype="<f4", mode="r", offset=40, shape=(nv, 6))
            indices = np.memmap(
                mesh, dtype="<u4", mode="r", offset=40 + nv * 24, shape=(ni // 3, 3)
            )
            doc = json.loads(
                (output_tex / (mesh.stem + ".json")).read_text(encoding="utf-8-sig")
            )
            if any(m.get("alpha_mode") == 2 for m in doc["materials"]):
                doc["uv"] = np.memmap(
                    output_tex / doc["uv_file"], dtype="<f4", mode="r", shape=(ni, 2)
                )
                preview(
                    vertices[:, :3],
                    indices,
                    doc,
                    output_tex,
                    a.output / (key + ".png"),
                    bounds,
                    canvas=canvas,
                    finish=False,
                    pass_kind="blend",
                    step=step,
                )
        runs = []
        for row in range(height):
            mask = canvas[0][row, :, 3] > 0
            changes = np.flatnonzero(np.diff(np.r_[False, mask, False].astype(np.int8)))
            for left, right in changes.reshape((-1, 2)):
                runs.append(
                    box(
                        bounds[0] + left * step,
                        bounds[5] - (row + 1) * step,
                        bounds[0] + right * step,
                        bounds[5] - row * step,
                    )
                )
        shape = union_all(runs)
        parts = list(shape.geoms) if hasattr(shape, "geoms") else [shape]
        rings = [
            list(map(list, p.exterior.simplify(0.25, preserve_topology=True).coords))
            for p in parts
            if p.geom_type == "Polygon" and p.area > 0.01
        ]
        for r in records:
            r["polygons"] = rings
        from PIL import Image

        Image.fromarray(canvas[0]).save(a.output / (key + ".png"))
        models.extend(records)
        print(
            json.dumps(
                dict(event="structure-model", message=f"Built {label}: {part} chunks")
            ),
            flush=True,
        )
    if not models:
        raise ValueError("No static models recovered for the selected categories")
    used_files = (
        {m["mesh"] for m in models}
        | {m["image"] for m in models}
        | {"index.json", "textures"}
    )
    for path in a.output.iterdir():
        if path.is_file() and path.name not in used_files:
            path.unlink()
    used_sidecars = {Path(m["mesh"]).stem + ".json" for m in models}
    used_textures = {Path(m["mesh"]).stem + ".uv.bin" for m in models}
    for name in used_sidecars:
        used_textures.update(
            m["texture"]
            for m in json.loads((output_tex / name).read_text(encoding="utf-8-sig"))[
                "materials"
            ]
            if m.get("texture")
        )
    for path in output_tex.iterdir():
        if path.name not in used_sidecars | used_textures:
            path.unlink()
    (a.output / "index.json").write_text(
        json.dumps(
            dict(
                schema_version=1,
                material_version=5,
                models=models,
                omitted=omitted,
                source="World instances and parent TRS from the selected world (Build18/Expansion); authored prefab renderers, UVs and albedo. Static poses, highest visible top projection; no animated shaders or web data.",
            ),
            indent=2,
        ),
        encoding="utf-8",
    )
    (a.work / "assessment.json").write_text(
        json.dumps(
            dict(
                candidates=len(targets),
                templates=len(templates),
                instances=len(placed),
                models=len(models),
                omitted=omitted,
            ),
            indent=2,
        ),
        encoding="utf-8",
    )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for key in ["game", "data", "output", "work", "assetstudio", "schema-probe"]:
        p.add_argument("--" + key, type=Path, required=True)
    p.add_argument("--categories", default="alien,degasi")
    p.add_argument("--dotnet", default="dotnet")
    p.add_argument("--model-cache", type=Path)
    p.add_argument(
        "--prefab-stems", help="Optional developer validation subset, comma-separated"
    )
    extract(p.parse_args())
