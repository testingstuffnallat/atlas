#!/usr/bin/env python3
"""Extract authoritative EntTechData prefab defaults.

AssetStudio resolves the selected game's bundles. Prefab-to-TechType mapping comes
from EntTechData, not filename guesses. The shared build_model helper below also
serves the base-planner, Aurora and structure model extractors; encyclopedia
entries themselves carry no model previews.
"""

from import_status import status
import argparse, base64, concurrent.futures, hashlib, json, math, os, re, shutil, struct, subprocess, threading, xml.etree.ElementTree as ET
from pathlib import Path
from extract_encyclopedia_details import component_rows, scalar
from game_layout import bundle_dir
from fs_utils import ensure_dir, resolve_path
from prefab_dump import (
    PREFAB_DUMP_TYPES,
    asset_file_stems,
    dump_complete,
    dump_usable,
)
import cache_key


def varint(data, offset):
    value = 0
    shift = 0
    while True:
        b = data[offset]
        offset += 1
        value |= (b & 127) << shift
        if b < 128:
            return value, offset
        shift += 7
        if shift > 63:
            raise ValueError("Invalid prefab database length")


def database(path):
    data = path.read_bytes()
    count = struct.unpack_from("<i", data)[0]
    offset = 4
    result = {}
    for _ in range(count):
        values = []
        for _ in range(2):
            size, offset = varint(data, offset)
            values.append(data[offset : offset + size].decode())
            offset += size
        result[values[0]] = values[1]
    return result


def prefab_map(enttech, enum_path, prefabs):
    enum = {
        int(n): s
        for s, n in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)", enum_path.read_text(encoding="utf-8-sig"), re.M
        )
    }
    mapping = {}
    stems = {}
    for ident, path in prefabs.items():
        stems.setdefault(Path(path).stem.lower(), []).append((ident, path))
    text = enttech.read_text(encoding="utf-8-sig")
    pairs = re.findall(r'string prefabName = "([^"]+)"\s+SInt32 techType = (\d+)', text)
    for name, n in pairs:
        tech = enum.get(int(n))
        matches = stems.get(name.lower(), [])
        if tech and tech != "None" and matches:
            mapping.setdefault(tech, []).extend(
                {"id": i, "prefab": p, "stem": Path(p).stem.lower()} for i, p in matches
            )
    return mapping


def index(folder):
    virtual = folder / "asset-index.json"
    if virtual.is_file():
        return [
            (i, n, k, src, Path(p) if p else None)
            for i, n, k, src, p in json.loads(virtual.read_text(encoding="utf-8-sig"))
        ]
    entries = [
        (
            int(asset.findtext("PathID")),
            asset.findtext("Name"),
            asset.findtext("Type"),
            asset.findtext("Source"),
        )
        for asset in ET.parse(folder / "assets.xml").getroot()
    ]
    # Exported files are not always flat "<pathID>.txt" beside the
    # list: batched and load-all dumps nest them under source folders
    # and use "<name> @<pathID>.txt" or "<name>_#<pathID>.txt" naming
    # (the other dump consumers already walk the tree for these).
    # Looking only beside assets.xml resolved no components at all
    # from such dumps, publishing empty scalars for every prefab.
    by_stem = {}
    for path in folder.rglob("*.txt"):
        if path.is_file():
            by_stem.setdefault(path.stem, []).append(path)
    name_counts = {}
    for _ident, name, _kind, _source in entries:
        name_counts[name] = name_counts.get(name, 0) + 1
    rows = []
    for ident, name, kind, source in entries:
        candidates = [
            path
            for stem in asset_file_stems(name, ident)
            for path in by_stem.get(stem, [])
        ]
        if not candidates and name and name_counts.get(name) == 1:
            # Oldest dumps used plain "<name>.txt"; only trust it when
            # the name identifies one listed asset unambiguously.
            candidates = by_stem.get(name, [])
        source_name = Path(source).name if source else None
        candidates.sort(
            key=lambda path: (
                source_name is not None and path.parent.name != source_name,
                path.parent != folder,
                len(path.parts),
                str(path),
            )
        )
        rows.append(
            (ident, name, kind, source, candidates[0] if candidates else None)
        )
    return rows


def prefab_root(assets, tech, numeric, prefab_name=None):
    """Some generated identifiers/TechTags have no readable dump in this Unity build.
    Resolve the same authored prefab by its root GameObject or typed gameplay component.
    """
    for ident, name, kind, src, path in assets:
        if (
            kind == "MonoBehaviour"
            and path
            and (
                (
                    name == "TechTag"
                    and scalar(path.read_text(encoding="utf-8-sig"), "type") == numeric
                )
                or (
                    name == "Constructable"
                    and scalar(path.read_text(encoding="utf-8-sig"), "techType")
                    == numeric
                )
                or name == tech
            )
        ):
            m = re.search(
                r"PPtr<GameObject> m_GameObject\s+int m_FileID = 0\s+SInt64 m_PathID = (-?\d+)",
                path.read_text(encoding="utf-8-sig"),
            )
            if m:
                return int(m[1]), src
    for ident, name, kind, src, path in assets:
        if kind == "GameObject" and name.casefold() == tech.casefold():
            return ident, src
    # EntTechData is the authoritative name-to-TechType join. Mature plants
    # often have no TechTag and their GameObject names differ from TechType.
    if prefab_name:
        sources = {
            src
            for _, name, kind, src, _ in assets
            if kind == "GameObject" and name.casefold() == prefab_name.casefold()
        }
        if len(sources) == 1:
            source = next(iter(sources))
            for ident, name, kind, src, _ in assets:
                if (
                    src == source
                    and kind == "GameObject"
                    and name.casefold() == prefab_name.casefold()
                ):
                    return ident, src
    return None, None


def read_components(folder, tech, numeric, links=None, prefab_name=None):
    assets = index(folder)
    primary = (
        (folder / "primary-source").read_text(encoding="utf-8-sig")
        if (folder / "primary-source").is_file()
        else None
    )
    root, source = prefab_root(
        [r for r in assets if r[3] == primary] if primary else assets,
        tech,
        numeric,
        prefab_name,
    )
    health_ids = set()
    for ident, name, kind, src, path in assets:
        if name == "LiveMixin" and src == source and path:
            match = re.search(
                r"PPtr<LiveMixinData> data\s+int m_FileID = (\d+)\s+SInt64 m_PathID = (-?\d+)",
                path.read_text(encoding="utf-8-sig"),
            )
            if match:
                target = (
                    source
                    if int(match[1]) == 0
                    else (links or {}).get((source, int(match[1])))
                )
                if target:
                    health_ids.add((target, int(match[2])))
    sections = []
    scalars = {}
    documents = {}
    if source is None:
        return sections, scalars, documents
    excluded = re.compile(
        r"^(?:VFX|FMOD|Animation|Animate|Animator|Sky|Shader|Material|LOD|Lod|Light|Sound|Voice|Particle|SFX|FX|Image|TextMeshPro|Canvas|RectTransform|Layout|Graphic|TMP)"
    )
    for ident, name, kind, src, path in assets:
        if (
            kind != "MonoBehaviour"
            or (src != source and (src, ident) not in health_ids)
            or not path
            or excluded.match(name)
        ):
            continue
        text = path.read_text(errors="replace", encoding="utf-8-sig").replace(
            "\r\n", "\n"
        )
        if text.lstrip().startswith("{"):
            continue  # Native/MonoScript JSON is not component data.
        rows = component_rows(text)
        if not rows:
            continue
        for row in rows:
            row["source"] = f"{tech} prefab / {name} @{ident}"
        sections.append({"title": f"{tech} — {name} defaults", "rows": rows})
        simple = {
            m[1]: scalar(text, m[1])
            for m in re.finditer(r"^\t(?:\w+) (\w+) = ", text, re.M)
        }
        scalars.setdefault(name, {}).update(simple)
        documents.setdefault(name, []).append(text)
    return sections, scalars, documents


def dependency_index(catalog):
    """Follow the selected prefab's Addressables dependency buckets, including shared bundles."""
    ids = catalog["m_InternalIds"]
    raw = base64.b64decode(catalog["m_EntryDataString"])
    buckets = base64.b64decode(catalog["m_BucketDataString"])
    count = struct.unpack_from("<i", raw)[0]
    if len(raw) != 4 + count * 28:
        raise ValueError("Invalid Addressables table")
    rows = [struct.unpack_from("<7i", raw, 4 + i * 28) for i in range(count)]
    links = []
    offset = 4
    for _ in range(struct.unpack_from("<i", buckets)[0]):
        _, n = struct.unpack_from("<2i", buckets, offset)
        offset += 8
        if n < 0 or offset + n * 4 > len(buckets):
            raise ValueError("Invalid Addressables bucket")
        links.append(struct.unpack_from("<" + "i" * n, buckets, offset))
        offset += n * 4
    by_path = {}
    for i, row in enumerate(rows):
        key = ids[row[0]].replace("\\", "/").lower()
        by_path.setdefault(key, []).append(i)
    return ids, rows, links, by_path


def prefab_dependencies(catalog, prefab, prepared=None):
    # Multiple catalog locations can describe the same prefab; follow their union.
    ids, rows, links, by_path = prepared or dependency_index(catalog)
    key = prefab.replace("\\", "/").lower()
    starts = [
        i
        for path, entries in by_path.items()
        if path == key or path.endswith("/" + key)
        for i in entries
    ]
    if not starts:
        raise ValueError("No authored prefab dependency entry: " + prefab)
    seen = set()
    result = set()
    todo = starts
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        row = rows[i]
        name = Path(ids[row[0]]).name
        if name.endswith(".bundle"):
            result.add(name)
        if 0 <= row[2] < len(links):
            todo.extend(links[row[2]])
    return sorted(result)


def stage_bundle(source, destination):
    """Read-only hard links avoid copying shared bundles repeatedly on one volume."""
    if destination.exists():
        return
    try:
        os.link(source, destination)
    except OSError:
        size = Path(source).stat().st_size
        print(
            f"hardlink fallback copied staged bundle {Path(source).name} "
            f"({size:,} bytes)",
            flush=True,
        )
        shutil.copy2(source, destination)




def source_links(folder, document):
    # A basename index avoids an O(sources² × external references) pointer join.
    sources = {row[3] for row in index(folder)}
    result = {}
    byname = {}
    for source in sources:
        byname.setdefault(Path(source).name, []).append(source)
    for source in sources:
        for fileid, name in enumerate(document.get(Path(source).name, []), 1):
            matches = byname.get(name, [])
            if len(matches) == 1:
                result[(source, fileid)] = matches[0]
    return result


def matrix(position, rotation, scale):
    x, y, z, w = [rotation.get(k, 0.0) for k in "XYZW"]
    sx, sy, sz = [scale.get(k, 1.0) for k in "XYZ"]
    px, py, pz = [position.get(k, 0.0) for k in "XYZ"]
    return [
        [
            (1 - 2 * y * y - 2 * z * z) * sx,
            (2 * x * y - 2 * z * w) * sy,
            (2 * x * z + 2 * y * w) * sz,
            px,
        ],
        [
            (2 * x * y + 2 * z * w) * sx,
            (1 - 2 * x * x - 2 * z * z) * sy,
            (2 * y * z - 2 * x * w) * sz,
            py,
        ],
        [
            (2 * x * z - 2 * y * w) * sx,
            (2 * y * z + 2 * x * w) * sy,
            (1 - 2 * x * x - 2 * y * y) * sz,
            pz,
        ],
        [0, 0, 0, 1],
    ]


def multiply(a, b):
    return [
        [sum(a[r][k] * b[k][c] for k in range(4)) for c in range(4)] for r in range(4)
    ]


def cross(a, b):
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def lod_identity(tid, transforms, names, parents, root):
    """Group equivalent renderer paths and choose the best *available* LOD."""
    chain = []
    levels = []
    while tid and tid != root:
        name = names.get(int(transforms[tid]["m_GameObject"]["m_PathID"]), "")
        match = re.search(r"(?:^|[_\s])lod[_\s]?(\d+)(?:$|[_\s])", name, re.I)
        if match:
            levels.append(int(match[1]))
            name = name[: match.start()] + name[match.end() :]
        if name:
            chain.append(name.lower())
        tid = parents.get(tid, 0)
    return tuple(reversed(chain)), max(levels, default=0)


# --- Shared parse caches ---------------------------------------------------
# Base Planning builds ~194 models over shared bundle views: the same dump
# JSON documents, view asset lists and OBJ meshes recur across pieces.
# Re-reading/re-parsing them per model dominated the catalogue phase.
# Keys include inode+size+mtime so rewritten files are never served stale;
# hard-linked view files share one entry.  Cached documents are read-only
# for every consumer below (transforms, renderers, materials, indexes).

_cache_lock = threading.Lock()
_json_cache = {}
_text_cache = {}
_assets_maps_cache = {}
_obj_cache = {}


def _file_key(path):
    stat = path.stat()
    return (stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns)


def json_file(path):
    """Parsed JSON document for path, cached; treat the result as read-only."""
    key = _file_key(path)
    with _cache_lock:
        hit = _json_cache.get(key)
    if hit is None:
        hit = json.loads(path.read_text(encoding="utf-8-sig"))
        with _cache_lock:
            if len(_json_cache) >= 32768:
                _json_cache.clear()
            _json_cache[key] = hit
    return hit


def text_file(path):
    """Dump text for path, cached by inode/size/mtime."""
    key = _file_key(path)
    with _cache_lock:
        hit = _text_cache.get(key)
    if hit is None:
        hit = path.read_text(encoding="utf-8-sig")
        with _cache_lock:
            if len(_text_cache) >= 32768:
                _text_cache.clear()
            _text_cache[key] = hit
    return hit


def _assets_maps(assets):
    """(byid, bykey) indexes over one asset list, built once per list."""
    with _cache_lock:
        hit = _assets_maps_cache.get(id(assets))
        if hit is not None and hit[0] is assets:
            return hit[1], hit[2]
    byid = {}
    bykey = {}
    for ident, name, kind, src, path in assets:
        byid.setdefault(ident, []).append((name, kind, src, path))
        bykey[(src, ident)] = (kind, path)
    with _cache_lock:
        if len(_assets_maps_cache) >= 64:
            _assets_maps_cache.clear()
        _assets_maps_cache[id(assets)] = (assets, byid, bykey)
    return byid, bykey


def _parsed_obj(path):
    """Parsed OBJ mesh, cached: (points, uvs, groups).

    points is an Nx3 float64 array with Unity X restored, uvs Mx2 float64,
    groups a list of (submesh, triangles, uv_triangles, invalid) runs in
    file order, triangles already fan-triangulated with restored winding.
    `invalid` records a face referencing a vertex not yet defined at that
    point in the file; the caller raises only for groups it actually uses,
    matching the line-by-line parser this replaces.
    """
    import numpy as np

    key = _file_key(path)
    with _cache_lock:
        hit = _obj_cache.get(key)
    if hit is not None:
        return hit
    points = []
    uvs = []
    groups = []
    submesh = 0
    group_count = 0
    run = None  # [submesh, tris, uv_tris, invalid]
    for line in path.read_text(encoding="utf-8-sig").splitlines():
        if line.startswith("v "):
            q = [float(x) for x in line.split()[1:4]]
            q[0] *= -1  # AssetStudio OBJ mirrors Unity X.
            points.append(q)
        elif line.startswith("vt "):
            uvs.append([float(x) for x in line.split()[1:3]])
        elif line.startswith("g "):
            group_count += 1
            suffix = re.search(r"_(\d+)$", line.split(maxsplit=1)[1])
            submesh = int(suffix[1]) if suffix else 0
            run = None
        elif line.startswith("f "):
            tokens = [t.split("/") for t in line.split()[1:]]
            ids = [int(t[0]) - 1 for t in tokens]
            uv_ids = [int(t[1]) - 1 if len(t) > 1 and t[1] else -1 for t in tokens]
            if run is None or run[0] != submesh:
                run = [submesh, [], [], False]
                groups.append(run)
            for j in range(1, len(ids) - 1):
                corners = (0, j + 1, j)
                face = [ids[k] for k in corners]
                if any(i < 0 or i >= len(points) for i in face):
                    run[3] = True
                run[1].append(face)
                run[2].append([uv_ids[k] for k in corners])
    hit = (
        np.asarray(points, dtype=np.float64).reshape(-1, 3),
        np.asarray(uvs, dtype=np.float64).reshape(-1, 2),
        [
            (
                sub,
                np.asarray(tris, dtype=np.int64).reshape(-1, 3),
                np.asarray(uv_tris, dtype=np.int64).reshape(-1, 3),
                invalid,
            )
            for sub, tris, uv_tris, invalid in groups
            if tris
        ],
    )
    with _cache_lock:
        if len(_obj_cache) >= 1024:
            _obj_cache.clear()
        _obj_cache[key] = hit
    return hit


def build_model(
    folder,
    meshes,
    tech,
    numeric,
    output,
    links=None,
    appearance=None,
    root_override=None,
    surface_filter=None,
    active_overrides=None,
    posed_vertices=None,
):
    """Resolve renderer -> mesh and transform links; reject ambiguous serialized identities."""
    assets = index(folder)
    byid, bykey = _assets_maps(assets)
    components = []
    primary = (
        (folder / "primary-source").read_text(encoding="utf-8-sig")
        if (folder / "primary-source").is_file()
        else None
    )
    root, source = root_override or prefab_root(
        [r for r in assets if r[3] == primary] if primary else assets, tech, numeric
    )
    if root is None:
        return None
    transforms = {}
    go_transform = {}
    names = {}
    parents = {}
    renderers = {}
    for ident, name, kind, src, path in assets:
        if src != source or not path:
            continue
        if kind not in (
            "Transform",
            "GameObject",
            "MeshFilter",
            "SkinnedMeshRenderer",
            "MeshRenderer",
        ):
            continue
        try:
            d = json_file(path)
        except ValueError:
            continue
        if kind == "GameObject":
            names[ident] = d.get("m_Name", "")
        elif kind == "Transform":
            transforms[ident] = d
            go = int(d["m_GameObject"]["m_PathID"])
            go_transform[go] = ident
            parents[ident] = int(d["m_Father"]["m_PathID"])
        if kind in ("MeshRenderer", "SkinnedMeshRenderer"):
            renderers[int(d["m_GameObject"]["m_PathID"])] = d
        if kind in ("MeshFilter", "SkinnedMeshRenderer") and d.get("m_Mesh", {}).get(
            "m_PathID"
        ):
            components.append(d)
    root_transform = go_transform.get(root)
    if root_transform is None:
        return None
    state_path = folder / "render-state.json"
    state = json_file(state_path).get(source, {}) if state_path.is_file() else {}
    root_data = transforms[root_transform]
    world = {
        root_transform: matrix({}, {"W": 1}, {"X": 1, "Y": 1, "Z": 1})
        if root_override
        else matrix({}, root_data["m_LocalRotation"], root_data["m_LocalScale"])
    }

    def resolve(tid, seen=None):
        if tid in world:
            return world[tid]
        seen = set() if seen is None else seen
        if tid in seen or tid not in transforms:
            return None
        seen.add(tid)
        parent = resolve(parents[tid], seen)
        if parent is None:
            return None
        t = transforms[tid]
        world[tid] = multiply(
            parent,
            matrix(t["m_LocalPosition"], t["m_LocalRotation"], t["m_LocalScale"]),
        )
        return world[tid]

    material_visibility = {}

    def surface_visible(pointer):
        from model_materials import technical_surface

        if not pointer or not pointer.get("m_PathID"):
            return False
        key = (pointer.get("m_FileID", 0), pointer["m_PathID"])
        if key not in material_visibility:
            target = source if not key[0] else (links or {}).get((source, key[0]))
            docs = [
                a
                for a in byid.get(key[1], [])
                if a[1] == "Material" and a[2] == target and a[3]
            ]
            doc = json_file(docs[0][3]) if len(docs) == 1 else {}
            material_visibility[key] = not technical_surface(
                doc.get("m_Name", pointer.get("Name", "")),
                doc.get("m_Shader", {}).get("Name", ""),
            ) and (surface_filter is None or surface_filter(doc))
        return material_visibility[key]

    def renderer_active(component):
        go = int(component["m_GameObject"]["m_PathID"])
        renderer = renderers.get(go, {})
        if state.get(str(renderer.get("m_PathID")), {}).get("enabled") is False:
            return False
        tid = go_transform.get(go)
        while tid and tid != root_transform:
            object_id = str(transforms[tid]["m_GameObject"]["m_PathID"])
            if (active_overrides or {}).get(
                object_id, state.get(object_id, {}).get("active")
            ) is False:
                return False
            tid = parents.get(tid, 0)
        return True

    best_lod = {}
    component_info = []
    for component in components:
        tid = go_transform.get(int(component["m_GameObject"]["m_PathID"]))
        transform = resolve(tid) if tid is not None else None
        info = None
        if transform is not None and renderer_active(component):
            key, level = lod_identity(tid, transforms, names, parents, root_transform)
            best_lod[key] = min(best_lod.get(key, level), level)
            info = (tid, transform, key, level)
        component_info.append(info)
    mesh_index = (
        json_file(folder / "mesh-index.json")
        if (folder / "mesh-index.json").is_file()
        else None
    )
    vertices = []
    faces = []
    vertex_blocks = []
    face_blocks = []
    vertex_total = 0
    surface = []
    for d, info in zip(components, component_info):
        if info is None:
            continue
        tid, transform, key, level = info
        if level != best_lod[key]:
            continue
        go = int(d["m_GameObject"]["m_PathID"])
        fileid = d["m_Mesh"].get("m_FileID", 0)
        mesh_source = source if fileid == 0 else (links or {}).get((source, fileid))
        meshid = int(d["m_Mesh"]["m_PathID"])
        choices = [
            a for a in byid.get(meshid, []) if a[1] == "Mesh" and a[2] == mesh_source
        ]
        if len(choices) != 1:
            continue
        source_mesh = (
            Path(
                mesh_index.get(
                    str(mesh_source) + "|" + str(meshid), "/nonexistent-model-mesh"
                )
            )
            if mesh_index is not None
            else meshes / (str(meshid) + ".obj")
        )
        if not source_mesh.is_file():
            continue
        # Optional static skin baking supplies root-local positions from the
        # selected game's Avatar; rigid import paths retain their old behavior.
        posed = (posed_vertices or {}).get(str(d.get("m_PathID")))
        points = []
        uvs = []
        base = vertex_total if root_override else len(vertices)
        submesh = 0
        groups = []
        renderer = renderers.get(go, {})
        materials = renderer.get("m_Materials", [])
        if root_override and (not renderer or not materials):
            continue
        if root_override and posed is None:
            # Cached parse + vectorised transform.  Element-wise float64
            # operations in the same order as the scalar sum below, so
            # vertices are byte-identical to the line-by-line path.
            import numpy as np

            raw_points, raw_uvs, groups = _parsed_obj(source_mesh)
            t = transform
            x, y, z = raw_points[:, 0], raw_points[:, 1], raw_points[:, 2]
            transformed = np.empty_like(raw_points)
            for r in range(3):
                transformed[:, r] = (
                    t[r][0] * x + t[r][1] * y + t[r][2] * z + t[r][3]
                )
            if not np.isfinite(transformed).all() or (
                len(transformed) and np.abs(transformed).max() > 10000
            ):
                raise ValueError("Invalid model vertex")
            for submesh, tris, uv_tris, invalid in groups:
                material = materials[min(submesh, len(materials) - 1)]
                if not surface_visible(material):
                    continue
                if invalid:
                    raise ValueError("Invalid model face")
                face_blocks.append(tris + base)
                if appearance is not None:
                    rows = np.zeros((len(tris), 3, 2))
                    valid = (uv_tris >= 0) & (uv_tris < len(raw_uvs))
                    rows[valid] = raw_uvs[uv_tris[valid]]
                    surface.append(
                        (material, source, rows.reshape(-1, 2).tolist())
                    )
            vertex_blocks.append(transformed)
            vertex_total += len(transformed)
            continue
        material = None
        for line in source_mesh.read_text(encoding="utf-8-sig").splitlines():
            if line.startswith("v "):
                q = [float(x) for x in line.split()[1:4]]
                q[0] *= -1  # AssetStudio OBJ mirrors Unity X.
                if posed is not None:
                    if len(points) >= len(posed):
                        raise ValueError("Static skin vertex count mismatch")
                    p = posed[len(points)]
                else:
                    p = [
                        sum(transform[r][c] * [*q, 1][c] for c in range(4))
                        for r in range(3)
                    ]
                if any(not math.isfinite(v) or abs(v) > 10000 for v in p):
                    raise ValueError("Invalid model vertex")
                points.append(p)
            elif line.startswith("vt "):
                uvs.append([float(x) for x in line.split()[1:3]])
            elif line.startswith("g "):
                groups.append(line)
                if root_override:
                    suffix = re.search(r"_(\d+)$", line.split(maxsplit=1)[1])
                    submesh = int(suffix[1]) if suffix else 0
                else:
                    submesh = len(groups) - 1
            elif line.startswith("f "):
                tokens = [t.split("/") for t in line.split()[1:]]
                ids = [int(t[0]) - 1 for t in tokens]
                uv_ids = [int(t[1]) - 1 if len(t) > 1 and t[1] else -1 for t in tokens]
                material = (
                    materials[min(submesh, len(materials) - 1)] if materials else None
                )
                if root_override and not surface_visible(material):
                    continue
                for j in range(1, len(ids) - 1):
                    face = [
                        ids[0],
                        ids[j + 1],
                        ids[j],
                    ]  # Restore winding after reversing X.
                    if any(i < 0 or i >= len(points) for i in face):
                        raise ValueError("Invalid model face")
                    faces.append([base + i for i in face])
                    if appearance is not None:
                        corners = [0, j + 1, j]
                        surface.append(
                            {
                                "uv": [
                                    uvs[uv_ids[k]]
                                    if 0 <= uv_ids[k] < len(uvs)
                                    else [0.0, 0.0]
                                    for k in corners
                                ],
                                "material": material,
                                "source": source,
                            }
                        )
        if root_override:
            import numpy as np

            vertex_blocks.append(
                np.asarray(points, dtype=np.float64).reshape(-1, 3)
            )
            if faces:
                face_blocks.append(np.asarray(faces, dtype=np.int64).reshape(-1, 3))
                faces = []
            vertex_total += len(points)
        else:
            vertices.extend(points)
    if root_override:
        if not face_blocks:
            return None
    elif not faces:
        return None
    if root_override:
        # Large placed facilities reuse vertices across submeshes. Compact unused
        # OBJ vertices and accumulate normals in native arrays rather than Python loops.
        import numpy as np

        points = np.concatenate(vertex_blocks).astype(np.float32)
        triangles = np.concatenate(face_blocks).astype(np.uint32)
        used, inverse = np.unique(triangles, return_inverse=True)
        points = points[used]
        triangles = inverse.reshape((-1, 3)).astype(np.uint32)
        if len(points) > 4000000 or len(triangles) > 2000000:
            raise ValueError("Static facility exceeds viewing budget")
        normals = np.zeros_like(points)
        t = points[triangles]
        n = np.cross(t[:, 1] - t[:, 0], t[:, 2] - t[:, 0])
        for corner in range(3):
            np.add.at(normals, triangles[:, corner], n)
        normals /= np.maximum(np.linalg.norm(normals, axis=1, keepdims=True), 1e-10)
        bounds = [*points.min(axis=0).tolist(), *points.max(axis=0).tolist()]
        ensure_dir(output.parent, parents=True, exist_ok=True)
        output.write_bytes(
            b"ATLAS3D1"
            + struct.pack("<II6f", len(points), triangles.size, *bounds)
            + np.concatenate([points, normals], axis=1).astype("<f4").tobytes()
            + triangles.astype("<u4").tobytes()
        )
        if appearance is not None:
            from extract_model_textures import material_bindings

            appearance.update(material_bindings(assets, links or {}, surface, output, bykey))
        return {
            "vertices": len(points),
            "triangles": len(triangles),
            "source": "Static prefab geometry; root transform replaced by authored world-instance TRS.",
        }
    if len(vertices) > 1000000 or len(faces) > 2000000:
        raise ValueError("Preview model exceeds viewing budget")
    normals = [[0.0, 0.0, 0.0] for _ in vertices]
    for face in faces:
        a, b, c = [vertices[i] for i in face]
        n = cross([b[i] - a[i] for i in range(3)], [c[i] - a[i] for i in range(3)])
        for v in face:
            for i in range(3):
                normals[v][i] += n[i]
    bounds = [min(v[i] for v in vertices) for i in range(3)] + [
        max(v[i] for v in vertices) for i in range(3)
    ]
    ensure_dir(output.parent, parents=True, exist_ok=True)
    with output.open("wb") as f:
        f.write(
            b"ATLAS3D1" + struct.pack("<II6f", len(vertices), len(faces) * 3, *bounds)
        )
        for p, n in zip(vertices, normals):
            length = math.sqrt(sum(v * v for v in n)) or 1
            f.write(struct.pack("<6f", *p, *[v / length for v in n]))
        for face in faces:
            f.write(struct.pack("<3I", *face))
    if appearance is not None:
        from extract_model_textures import material_bindings

        appearance.update(material_bindings(assets, links or {}, surface, output, bykey))
    return {
        "vertices": len(vertices),
        "triangles": len(faces),
        "source": "Renderer mesh references and root-relative prefab transforms; static rest pose without materials or animation.",
    }


def extract(
    game,
    enttech,
    enum_path,
    assetstudio,
    schema_probe,
    dotnet,
    work,
    output,
    existing=None,
    tech_types=None,
):
    # Existing dumps may live in several roots (capability/poi/ion);
    # first root with a complete dump for a stem wins.
    existing_roots = (
        [existing]
        if existing is None or isinstance(existing, Path)
        else list(existing)
    )
    existing_roots = [root for root in existing_roots if root is not None]

    def existing_dump(stem):
        for root in existing_roots:
            candidate = root / stem
            # A dump without GameObject assets cannot resolve prefabs
            # that have no TechTag (mature plants especially), so it
            # is not complete here however usable it is elsewhere;
            # fall through to an own export instead of trusting it.
            if dump_complete(candidate):
                return candidate
        return None

    def existing_usable_dump(stem):
        # Best-effort fallback: an incomplete (e.g. MonoBehaviour-only)
        # dump still resolves prefabs carrying a TechTag, so it beats
        # recording the prefab unresolved when a fresh export of its
        # bundle produces no usable dump at all.
        for root in existing_roots:
            candidate = root / stem
            if dump_usable(candidate):
                return candidate
        return None

    stem_locks = {}
    stem_locks_guard = threading.Lock()

    def stem_lock(stem):
        with stem_locks_guard:
            return stem_locks.setdefault(stem, threading.Lock())

    mapping = prefab_map(
        enttech,
        enum_path,
        database(game / "StreamingAssets/SNUnmanagedData/prefabs.db"),
    )
    if tech_types:
        mapping = {k: v for k, v in mapping.items() if k in tech_types}
    enum = {
        s: int(n)
        for s, n in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)", enum_path.read_text(encoding="utf-8-sig"), re.M
        )
    }
    bundles = bundle_dir(game)
    ensure_dir(work, parents=True, exist_ok=True)
    ensure_dir(output, parents=True, exist_ok=True)
    # One directory scan serves every TechType instead of a glob per prefab.
    bundle_paths = sorted(bundles.glob("*.bundle"))
    prefab_bundles = {}
    for bundle in bundle_paths:
        if ".prefab_" in bundle.name:
            prefab_bundles.setdefault(bundle.name.split(".prefab_", 1)[0], bundle)
    cache = work / "parsed-prefabs"
    ensure_dir(cache, exist_ok=True)
    # Parsed-prefab checkpoints key on the producing code closure,
    # the AssetStudio/SchemaProbe binaries and dotnet that produced
    # the dumps being parsed, and every input read (EntTech/enum
    # evidence, prefab database, catalog, Managed assemblies, bundle
    # stats) -- not a manual format string someone must remember to
    # bump after a parser fix.
    fingerprint = cache_key.payload_digest(
        {
            "code": cache_key.code_digest([Path(__file__)]),
            "assetstudio": cache_key.binary_digest(assetstudio),
            "schema_probe": cache_key.binary_digest(schema_probe),
            "dotnet": cache_key.dotnet_identity(dotnet),
            "enttech": cache_key.file_digest(enttech),
            "enum": cache_key.file_digest(enum_path),
            "prefabs_db": cache_key.file_digest(
                game / "StreamingAssets/SNUnmanagedData/prefabs.db"
            ),
            "catalog": [
                cache_key.file_digest(game / "StreamingAssets/aa" / name)
                for name in ("catalog.json", "catalog.bin")
            ],
            "managed": cache_key.managed_identity(game / "Managed"),
            "bundles": [
                cache_key.stat_identity(path) for path in bundle_paths
            ],
            "models": False,
        }
    )
    marker = cache / "fingerprint"
    if not marker.is_file() or marker.read_text(encoding="utf-8-sig") != fingerprint:
        shutil.rmtree(resolve_path(cache))
        ensure_dir(cache)
        marker.write_text(fingerprint, encoding="utf-8")
    # Pre-export every needed dump in batched AssetStudio loads (shared
    # cache with the other prefab stages) instead of one process per tech.
    from asset_export_cache import ExportCache

    export_cache = ExportCache(
        work.parent / "asset-export-cache",
        dotnet,
        assetstudio,
        game / "Managed",
    )
    dump_jobs = {}
    for tech, records in mapping.items():
        if (cache / (tech + ".json")).is_file():
            continue
        for record in records:
            stem = record["stem"]
            bundle = prefab_bundles.get(stem)
            if bundle is None or stem in dump_jobs:
                continue
            if existing_dump(stem) is not None:
                continue
            dump_jobs[stem] = dict(
                source=bundle,
                destination=work / stem / "dump",
                # Identical to the capability-prefab dump, so
                # the shared export cache (and the shared
                # capability-prefabs work link) serves this stage
                # instead of re-exporting every prefab all-types.
                # GameObject assets are required: read_components
                # resolves prefabs without a TechTag by their
                # authored GameObject name.
                options=[
                    "-m",
                    "dump",
                    "-t",
                    PREFAB_DUMP_TYPES,
                    "-g",
                    "none",
                    "-f",
                    "pathID",
                    "--export-asset-list",
                    "xml",
                    "-r",
                ],
                stem=stem,
                log=work / (stem + ".log"),
            )
    if dump_jobs:
        export_cache.export_many(list(dump_jobs.values()))

    def export(item):
        tech, records = item
        cached = cache / (tech + ".json")
        if cached.is_file():
            data = json.loads(cached.read_text(encoding="utf-8-sig"))
            # A checkpoint with unresolved prefabs records a dump
            # problem, not authored data: the fingerprint does not
            # cover dump contents, so trusting it would keep serving
            # empty scalars after the dumps are refreshed. Reparse.
            if not data.get("unresolved_prefabs"):
                data["prefab_count"] = len(records)
                # Checkpoints from the removed model-preview mode may
                # carry dangling model references; never republish them.
                data.pop("model", None)
                data.pop("model_status", None)
                return tech, data
        sections = []
        scalars = {}
        documents = {}
        unresolved = []
        def export_record(stem, bundle):
            folder = work / stem
            ensure_dir(folder, parents=True, exist_ok=True)
            old = existing_dump(stem)
            use_old = old is not None

            def run(options, destination, source=None):
                command = [
                    str(dotnet),
                    str(assetstudio),
                    str(source or bundle),
                    *options,
                    "-g",
                    "none",
                    "-f",
                    "pathID",
                    "--assembly-folder",
                    str(game / "Managed"),
                    "--export-asset-list",
                    "xml",
                    "-o",
                    str(destination),
                    "-r",
                ]
                with (work / (stem + ".log")).open("a", encoding="utf-8") as log:
                    subprocess.run(
                        command,
                        env=dict(os.environ, DOTNET_ROLL_FORWARD="Major"),
                        stdout=log,
                        stderr=log,
                        check=True,
                    )

            if not use_old and not dump_complete(folder / "dump"):
                # A stale narrow dump left by an earlier import must
                # not merge into the fresh export. Keep a usable one
                # aside, though: if the fresh export produces nothing
                # readable, the narrow dump is still the best evidence
                # available for this prefab.
                backup = folder / "dump-incomplete"
                if backup.exists():
                    shutil.rmtree(resolve_path(backup))
                if dump_usable(folder / "dump"):
                    (folder / "dump").replace(backup)
                elif (folder / "dump").exists():
                    shutil.rmtree(resolve_path(folder / "dump"))
                run(["-m", "dump", "-t", PREFAB_DUMP_TYPES], folder / "dump")
                if not dump_usable(folder / "dump") and backup.exists():
                    if (folder / "dump").exists():
                        shutil.rmtree(resolve_path(folder / "dump"))
                    backup.replace(folder / "dump")
                elif backup.exists():
                    shutil.rmtree(resolve_path(backup))
            dump = old if use_old else folder / "dump"
            if not dump_usable(dump):
                # The bundle exported no readable asset index (no
                # assets of the requested types, as scenery bundles
                # holding only meshes/materials do, or a truncated
                # dump). One such prefab must not abort the whole
                # import: fall back to any usable existing dump, else
                # record the prefab unresolved.
                fallback = existing_usable_dump(stem)
                if fallback is None:
                    if not use_old:
                        shutil.rmtree(resolve_path(folder), ignore_errors=True)
                    return None
                dump = fallback
                use_old = True
            try:
                return read_components(dump, tech, enum[tech], prefab_name=stem)
            finally:
                if not use_old:
                    # No duplicated raw game exports retained in
                    # completed cache.
                    shutil.rmtree(resolve_path(folder), ignore_errors=True)

        for record in records:
            stem = record["stem"]
            bundle = prefab_bundles.get(stem)
            if bundle is None:
                unresolved.append(stem)
                continue
            # Records sharing a stem (one prefab serving several
            # TechTypes) share its dump folder, which export_record
            # deletes when done; serialise them so one thread cannot
            # delete or re-export a dump another is parsing.
            with stem_lock(stem):
                outcome = export_record(stem, bundle)
            if outcome is None:
                unresolved.append(stem)
                continue
            parsed, values, texts = outcome
            if not parsed and not values:
                # No source resolved for this prefab: its components
                # are missing from every downstream list. Record it
                # instead of publishing the gap silently.
                unresolved.append(stem)
            sections.extend(parsed)
            for k, v in values.items():
                scalars.setdefault(k, {}).update(v)
            for k, v in texts.items():
                documents.setdefault(k, []).extend(v)
        data = dict(
            prefab_count=len(records),
            sections=sections,
            scalars=scalars,
            documents=documents,
        )
        if unresolved:
            data["unresolved_prefabs"] = unresolved
        else:
            # Only fully resolved records are checkpointed; see the
            # checkpoint read above.
            cached.write_text(
                json.dumps(data, ensure_ascii=False) + "\n", encoding="utf-8"
            )
        return tech, data

    result = {"schema_version": 1, "extraction_version": 8, "by_tech": {}}
    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        for completed, (tech, data) in enumerate(
            pool.map(export, sorted(mapping.items())), 1
        ):
            result["by_tech"][tech] = data
            print(
                json.dumps(
                    {
                        "event": "prefab",
                        "techtype": tech,
                        "completed": completed,
                        "total": len(mapping),
                        "script_fraction": 0.05
                        + 0.85 * completed / max(1, len(mapping)),
                    }
                ),
                flush=True,
            )
    unresolved = sorted(
        stem
        for data in result["by_tech"].values()
        for stem in data.get("unresolved_prefabs", [])
    )
    if unresolved:
        print(
            json.dumps(
                {
                    "event": "prefab-unresolved",
                    "count": len(unresolved),
                    "prefabs": unresolved,
                }
            ),
            flush=True,
        )
    status("Writing Encyclopedia object statistics", 0.94)
    (output / "encyclopedia-prefab-data.json").write_text(
        json.dumps(result, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for k in [
        "game",
        "enttech",
        "enum",
        "assetstudio",
        "schema-probe",
        "work",
        "output",
    ]:
        p.add_argument("--" + k, type=Path, required=True)
    p.add_argument(
        "--tech-types", help="Optional comma-separated developer fixture subset"
    )
    p.add_argument("--dotnet", default="dotnet")
    p.add_argument("--existing", type=Path, action="append")
    a = p.parse_args()
    extract(
        a.game,
        a.enttech,
        a.enum,
        a.assetstudio,
        a.schema_probe,
        a.dotnet,
        a.work,
        a.output,
        a.existing,
        set(a.tech_types.split(",")) if a.tech_types else None,
    )


if __name__ == "__main__":
    main()
