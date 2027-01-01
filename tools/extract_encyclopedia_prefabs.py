#!/usr/bin/env python3
"""Extract authoritative EntTechData prefab defaults.

AssetStudio resolves the selected game's bundles. Prefab-to-TechType mapping comes
from EntTechData, not filename guesses. The shared build_model helper below also
serves the base-planner, Aurora and structure model extractors; encyclopedia
entries themselves carry no model previews.
"""

from import_status import status
import argparse, base64, concurrent.futures, json, math, os, re, shutil, struct, subprocess, threading, xml.etree.ElementTree as ET
from pathlib import Path
from extract_encyclopedia_details import component_rows, scalar
from game_layout import bundle_dir
from fs_utils import ensure_dir, normalize_command, normalize_env, run_child, resolve_path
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


def _normalised_name(value):
    return re.sub(r"[^0-9a-z]+", "", str(value or "").casefold())


def _source_key(value):
    return Path(str(value or "").replace("\\", "/")).name.casefold()


def _containers(folder):
    """Prefab container path -> serialized source, from ``assets.xml``.

    The container is AssetStudio's authoritative record of which
    serialized source holds a named prefab; name/TechTag matching is
    only a fallback when no container was recorded.
    """
    assets = Path(folder) / "assets.xml"
    if not assets.is_file():
        return {}
    try:
        root = ET.parse(assets).getroot()
    except (OSError, ET.ParseError):
        return {}
    result = {}
    for asset in root:
        container = (asset.findtext("Container") or "").replace("\\", "/")
        source = asset.findtext("Source")
        if container and source:
            result.setdefault(container.casefold(), source)
            result.setdefault(Path(container).stem.casefold(), source)
    return result


def index(folder):
    folder = Path(folder)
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
            {
                "gameobject": "GameObject",
                "monobehaviour": "MonoBehaviour",
            }.get(
                (asset.findtext("Type") or "").casefold(),
                asset.findtext("Type"),
            ),
            asset.findtext("Source"),
        )
        for asset in ET.parse(folder / "assets.xml").getroot()
    ]
    # Exported files are not always flat "<pathID>.txt" beside the
    # list: batched and load-all dumps nest them under source folders
    # and use "<name> @<pathID>.txt" or "<name>_#<pathID>.txt" naming
    # (the other dump consumers already walk the tree for these).
    # Accept the other separator variants generically as well: the
    # PathID token plus the asset name identifies the file whatever
    # separator the producing AssetStudio build chose.
    by_stem = {}
    by_id = {}
    for pattern in ("*.txt", "*.json"):
        for path in folder.rglob(pattern):
            if not path.is_file() or path.name in (
                "asset-index.json",
                "mesh-index.json",
                "render-state.json",
                "atlas-export-cache.json",
            ):
                continue
            by_stem.setdefault(path.stem, []).append(path)
            match = re.search(r"(?:^|[^0-9])(-?\d+)$", path.stem) or re.match(
                r"(-?\d+)(?:[^0-9]|$)", path.stem
            )
            if match:
                by_id.setdefault(int(match[1]), []).append(path)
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
        if not candidates:
            candidates = [
                path
                for path in by_id.get(ident, [])
                if not name
                or _normalised_name(name) in _normalised_name(path.stem)
                or _normalised_name(path.stem) == str(abs(ident))
            ]
        if not candidates and name and name_counts.get(name) == 1:
            candidates = by_stem.get(name, [])
        source_name = _source_key(source)
        candidates.sort(
            key=lambda path: (
                bool(source_name)
                and _source_key(path.parent.name) != source_name,
                path.parent != folder,
                path.suffix != ".txt",
                len(path.parts),
                str(path),
            )
        )
        rows.append(
            (ident, name, kind, source, candidates[0] if candidates else None)
        )
    return rows


def _game_object_pointer(text):
    match = re.search(
        r"PPtr<GameObject>\s+m_GameObject\s+int\s+m_FileID\s*=\s*0\s+"
        r"SInt64\s+m_PathID\s*=\s*(-?\d+)",
        text,
    )
    if match:
        return int(match[1])
    try:
        document = json.loads(text)
    except ValueError:
        return None
    if isinstance(document, dict):
        pointer = document.get("m_GameObject")
        if isinstance(pointer, dict) and pointer.get("m_FileID", 0) == 0:
            try:
                return int(pointer["m_PathID"])
            except (KeyError, TypeError, ValueError):
                return None
    return None


def _component_scalar(text, key):
    value = scalar(text, key)
    if value is not None:
        return value
    try:
        document = json.loads(text)
    except ValueError:
        return None
    return document.get(key) if isinstance(document, dict) else None


def prefab_root(
    assets, tech, numeric, prefab_name=None, class_id=None, containers=None
):
    """Resolve a prefab's root GameObject and serialized source.

    Authoritative identities first: the PrefabIdentifier classId from
    the prefab database and the AssetStudio container record.  Then
    TechTag/Constructable, then authored GameObject names (normalised,
    so ``small_plant`` matches ``SmallPlant``).  A dump holding one
    serialized source -- the normal single-bundle capability/own dump
    -- resolves to that source even when every name differs: its
    components are that prefab's by construction.  Requiring a name
    or TechTag match there left whole imports unresolved when the
    dump naming/source shape changed.
    """
    readable = [
        row
        for row in assets
        if row[2] == "MonoBehaviour" and row[4] and Path(row[4]).is_file()
    ]
    texts = {}

    def text(row):
        if row not in texts:
            texts[row] = Path(row[4]).read_text(
                errors="replace", encoding="utf-8-sig"
            )
        return texts[row]

    if class_id:
        for row in readable:
            if row[1] == "PrefabIdentifier" and str(
                _component_scalar(text(row), "classId")
            ) == str(class_id):
                return _game_object_pointer(text(row)), row[3]
    container_source = None
    if prefab_name and containers:
        source = containers.get(str(prefab_name).casefold()) or next(
            (
                src
                for container, src in containers.items()
                if Path(container).stem.casefold()
                == str(prefab_name).casefold()
            ),
            None,
        )
        if source is not None:
            roots = [
                row
                for row in assets
                if row[2] == "GameObject"
                and _source_key(row[3]) == _source_key(source)
                and _normalised_name(row[1])
                in {_normalised_name(prefab_name), _normalised_name(tech)}
            ]
            if roots:
                return roots[0][0], source
            container_source = source
    component_source = None
    for row in readable:
        _ident, name, _kind, src, _path = row
        if (
            (
                name == "TechTag"
                and _component_scalar(text(row), "type") == numeric
            )
            or (
                name == "Constructable"
                and _component_scalar(text(row), "techType") == numeric
            )
            or name == tech
        ):
            root = _game_object_pointer(text(row))
            if root is not None:
                return root, src
            # The component itself proves the source even when its
            # GameObject pointer is not readable in this dump shape;
            # keep it as a fallback below the GameObject name match,
            # which can still supply the root for model building.
            component_source = component_source or src
    wanted = {
        _normalised_name(value) for value in (tech, prefab_name) if value
    }
    matches = [
        row
        for row in assets
        if row[2] == "GameObject" and _normalised_name(row[1]) in wanted
    ]
    if matches:
        def component_count(source):
            return sum(
                1
                for row in readable
                if _source_key(row[3]) == _source_key(source)
            )

        matches.sort(key=lambda row: -component_count(row[3]))
        return matches[0][0], matches[0][3]
    if component_source is not None:
        return None, component_source
    if container_source is not None:
        return None, container_source
    sources = []
    for row in readable:
        if row[3] not in sources:
            sources.append(row[3])
    if len(sources) == 1:
        return None, sources[0]
    # Load-all dumps carry dependency sources beside the prefab's
    # own.  Exactly one source holding a PrefabIdentifier is that
    # prefab's source even when its classId/name did not match the
    # records above (renamed roots, stale database identities).
    identifier_sources = []
    for row in readable:
        if row[1] == "PrefabIdentifier" and row[3] not in identifier_sources:
            identifier_sources.append(row[3])
    if len(identifier_sources) == 1:
        return None, identifier_sources[0]
    return None, None


def _json_component(text):
    """(rows, scalars) for a JSON-encoded MonoBehaviour dump."""
    try:
        document = json.loads(text)
    except ValueError:
        return [], {}
    if not isinstance(document, dict):
        return [], {}
    rows = []
    scalars = {}
    for key, value in document.items():
        if key.startswith("m_") or isinstance(value, (dict, list)):
            continue
        scalars[key] = value
        rows.append({"label": key, "value": str(value)})
    return rows, scalars


def read_components(
    folder, tech, numeric, links=None, prefab_name=None, class_id=None
):
    folder = Path(folder)
    assets = index(folder)
    primary = None
    if (folder / "primary-source").is_file():
        primary = (
            (folder / "primary-source")
            .read_text(encoding="utf-8-sig")
            .strip()
            or None
        )
    scoped = assets
    if primary:
        # primary-source records the source basename in model views
        # while assets.xml may carry a fuller Source value (and the
        # marker may carry a trailing newline); compare normalised,
        # and never let a stale marker filter out every asset.
        filtered = [
            row for row in assets if _source_key(row[3]) == _source_key(primary)
        ]
        if filtered:
            scoped = filtered
    containers = _containers(folder)
    root, source = prefab_root(
        scoped,
        tech,
        numeric,
        prefab_name,
        class_id=class_id,
        containers=containers,
    )
    if source is None and scoped is not assets:
        root, source = prefab_root(
            assets,
            tech,
            numeric,
            prefab_name,
            class_id=class_id,
            containers=containers,
        )
    health_ids = set()
    for ident, name, kind, src, path in assets:
        if (
            name == "LiveMixin"
            and src == source
            and path
            and Path(path).is_file()
        ):
            match = re.search(
                r"PPtr<LiveMixinData> data\s+int m_FileID = (\d+)\s+SInt64 m_PathID = (-?\d+)",
                Path(path).read_text(errors="replace", encoding="utf-8-sig"),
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
            or not name
            or (
                _source_key(src) != _source_key(source)
                and (src, ident) not in health_ids
            )
            or not path
            or not Path(path).is_file()
            or excluded.match(name)
        ):
            continue
        text = Path(path).read_text(
            errors="replace", encoding="utf-8-sig"
        ).replace("\r\n", "\n")
        if text.lstrip().startswith("{"):
            rows, simple = _json_component(text)
            if not rows:
                continue
        else:
            rows = component_rows(text)
            if not rows:
                continue
            simple = {
                m[1]: scalar(text, m[1])
                for m in re.finditer(
                    r"^\s+(?:\w+ )?(\w+) = ", text, re.M
                )
            }
        for row in rows:
            row["source"] = f"{tech} prefab / {name} @{ident}"
        sections.append({"title": f"{tech} – {name} defaults", "rows": rows})
        scalars.setdefault(name, {}).update(simple)
        documents.setdefault(name, []).append(text)
    return sections, scalars, documents


def _dump_shape(folder):
    """Bounded, log-safe summary of one prefab dump's actual shape.

    Unresolved-prefab failures have repeatedly been diagnosed from
    counts alone (668 unresolved, foods=0) without seeing whether
    the dumps were missing, empty, unreadable, multi-source, or in
    a format the parser does not recognise.  This records exactly
    that, bounded so a whole-import failure stays one log event:
    entry/file counts, types, sources, and the head of one readable
    MonoBehaviour file so a format change is visible in the log.
    """
    folder = Path(folder)
    shape = {
        "exists": folder.is_dir(),
        "usable": dump_usable(folder),
        "complete": dump_complete(folder),
        "assets_xml": (folder / "assets.xml").is_file(),
        "asset_index": (folder / "asset-index.json").is_file(),
    }
    if not shape["exists"]:
        return shape
    files = [
        path
        for pattern in ("*.txt", "*.json")
        for path in folder.rglob(pattern)
        if path.is_file()
    ]
    shape["exported_files"] = len(files)
    shape["file_names"] = sorted(path.name for path in files)[:12]
    try:
        rows = index(folder)
    except Exception as error:  # diagnostics must never abort
        shape["index_error"] = f"{type(error).__name__}: {error}"[:300]
        return shape
    shape["entries"] = len(rows)
    types = {}
    sources = []
    readable = []
    for _ident, name, kind, source, path in rows:
        types[str(kind)] = types.get(str(kind), 0) + 1
        if source and source not in sources:
            sources.append(source)
        if kind == "MonoBehaviour" and path and Path(path).is_file():
            readable.append((name, Path(path)))
    shape["types"] = types
    shape["sources"] = sources[:8]
    shape["source_count"] = len(sources)
    shape["readable_mono_behaviours"] = len(readable)
    shape["mono_behaviour_names"] = sorted(
        {str(name) for name, _path in readable}
    )[:16]
    if readable:
        name, path = readable[0]
        try:
            head = path.read_text(
                errors="replace", encoding="utf-8-sig"
            ).splitlines()[:12]
        except OSError as error:
            head = [f"<unreadable: {error}>"]
        shape["sample_component"] = {
            "name": name,
            "file": path.name,
            "head": [line[:200] for line in head],
        }
    return shape


def _log_tail(path, lines=20):
    try:
        text = Path(path).read_text(errors="replace", encoding="utf-8-sig")
    except OSError:
        return []
    return [line[:300] for line in text.splitlines()[-lines:]]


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


def lod_chain_identity(chain):
    """LOD identity for an already-resolved name chain below the model root.

    Same grouping as lod_identity, but the chain may cross a PrefabSpawn
    edge: the spawner path plus the spawned root name keep two spawns of
    one prefab (and their LOD variants) in separate groups.
    """
    names = []
    levels = []
    for name in chain:
        match = re.search(r"(?:^|[_\s])lod[_\s]?(\d+)(?:$|[_\s])", name, re.I)
        if match:
            levels.append(int(match[1]))
            name = name[: match.start()] + name[match.end() :]
        if name:
            names.append(name.lower())
    return tuple(names), max(levels, default=0)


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
_assets_by_source_cache = {}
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


def _assets_by_source(assets):
    """Asset rows grouped by serialized source, built once per row list."""
    with _cache_lock:
        hit = _assets_by_source_cache.get(id(assets))
        if hit is not None and hit[0] is assets:
            return hit[1]
    by_source = {}
    for asset_index, row in enumerate(assets):
        by_source.setdefault(row[3], []).append((asset_index, row))
    with _cache_lock:
        if len(_assets_by_source_cache) >= 64:
            _assets_by_source_cache.clear()
        _assets_by_source_cache[id(assets)] = (assets, by_source)
    return by_source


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


def _owner_path_id(document):
    if not isinstance(document, dict):
        return None
    pointer = document.get("m_GameObject")
    if not isinstance(pointer, dict):
        return None
    try:
        path_id = int(pointer.get("m_PathID") or 0)
    except (TypeError, ValueError):
        return None
    return path_id or None


# PrefabSpawnBase.SpawnType order is OnStart, Intermittent, OnAwake,
# OnNewBorn, Manual. Only the automatic types instantiate without an
# external trigger, so only they are part of a static prefab model:
# Intermittent is a timed random respawn and Manual needs a proven
# owner call (the floor-plan extractor expands proven Manual
# Addressables spawners separately). Plain PrefabSpawn only here;
# AddressablesPrefabSpawn carries an asset reference, not a direct
# GameObject pointer, and is expanded by its own consumers.
AUTO_SPAWN_TYPES = {0, 2, 3}
# A spawn graph that branches without repeating an ancestor root can
# still explode combinatorially; fail loudly instead of truncating a
# model silently or hanging the import.
MAX_SPAWN_INSTANCES = 4096


def _spawn_pointer(text, field):
    """(file_id, path_id) for a serialized PPtr field, or None if absent."""
    match = re.search(
        r"PPtr<[^>]+>\s+"
        + re.escape(field)
        + r"\s+int\s+m_FileID\s*=\s*(-?\d+)\s+SInt64\s+m_PathID\s*=\s*(-?\d+)",
        text,
    )
    if match:
        return int(match[1]), int(match[2])
    try:
        document = json.loads(text)
    except ValueError:
        return None
    if isinstance(document, dict):
        pointer = document.get(field)
        if isinstance(pointer, dict) and "m_PathID" in pointer:
            try:
                return int(pointer.get("m_FileID", 0)), int(pointer["m_PathID"])
            except (TypeError, ValueError):
                return None
    return None


def _spawn_scalar(text, field):
    """Top-level serialized scalar field from a MonoBehaviour dump."""
    match = re.search(
        r"^\t(?:\w+ )?" + re.escape(field) + r" = (.*)$", text, re.M
    )
    if match:
        raw = match[1].strip()
        if raw in ("True", "False"):
            return raw == "True"
        try:
            return int(raw)
        except ValueError:
            return raw
    try:
        document = json.loads(text)
    except ValueError:
        return None
    return document.get(field) if isinstance(document, dict) else None


def parse_prefab_spawn(text):
    """Serialized plain PrefabSpawn fields, with PrefabSpawnBase defaults."""
    owner = _spawn_pointer(text, "m_GameObject")
    spawn_type = _spawn_scalar(text, "spawnType")
    return {
        "owner": owner[1] if owner and owner[0] == 0 else None,
        "spawn_type": spawn_type if isinstance(spawn_type, int) else 0,
        "prefab": _spawn_pointer(text, "prefab"),
        "attach": _spawn_pointer(text, "attachToParent"),
        "use_prefab_transform": bool(
            _spawn_scalar(text, "usePrefabTransformAsLocal")
        ),
        "use_current_transform": bool(
            _spawn_scalar(text, "useCurrentTransformAsLocal")
        ),
        # keepScale is the one PrefabSpawnBase flag defaulting true.
        "keep_scale": _spawn_scalar(text, "keepScale") is not False,
        "deactivate_on_spawn": bool(_spawn_scalar(text, "deactivateOnSpawn")),
        "inherit_layer": bool(_spawn_scalar(text, "inheritLayer")),
    }


def spawn_local_matrix(spawn, spawner_local, prefab_local):
    """Spawned root local matrix under its parent, per PrefabSpawnBase.

    Instantiate(prefab, parent) starts from the prefab root's authored
    local TRS. SpawnObj then rewrites it unless
    usePrefabTransformAsLocal: useCurrentTransformAsLocal copies the
    spawner transform's local position/rotation (scale retained),
    keepScale zeroes position/rotation (scale retained), and otherwise
    ZeroTransform also resets scale to one.
    """
    if spawn["use_prefab_transform"]:
        return matrix(
            prefab_local["m_LocalPosition"],
            prefab_local["m_LocalRotation"],
            prefab_local["m_LocalScale"],
        )
    if spawn["use_current_transform"]:
        return matrix(
            spawner_local["m_LocalPosition"],
            spawner_local["m_LocalRotation"],
            prefab_local["m_LocalScale"],
        )
    if spawn["keep_scale"]:
        return matrix({}, {"W": 1}, prefab_local["m_LocalScale"])
    return matrix({}, {"W": 1}, {"X": 1, "Y": 1, "Z": 1})


def source_links_from_rows(rows, document):
    """source_links() over already-merged rows instead of a folder."""
    sources = {row[3] for row in rows}
    byname = {}
    for source in sources:
        byname.setdefault(Path(source).name, []).append(source)
    result = {}
    for source in sources:
        for fileid, name in enumerate(document.get(Path(source).name, []), 1):
            matches = byname.get(name, [])
            if len(matches) == 1:
                result[(source, fileid)] = matches[0]
    return result


def spawn_reachable_sources(rows, primary, links):
    """Primary source plus plain PrefabSpawn target sources, transitively.

    Views carry render/physics state only for these sources: a spawned
    root in another serialized source needs its authored active and
    renderer-enabled state, but state for every dependency source in a
    batch view would dwarf the model data. Only automatic spawn types
    expand into a static model, so only they pull in state.
    """
    if primary is None:
        return set()
    by_source = _assets_by_source(rows)
    reached = {primary}
    pending = [primary]
    while pending:
        source = pending.pop()
        for _asset_index, (_ident, name, kind, _src, path) in by_source.get(
            source, []
        ):
            if kind != "MonoBehaviour" or name != "PrefabSpawn" or not path:
                continue
            try:
                spawn = parse_prefab_spawn(text_file(Path(path)))
            except OSError:
                continue
            if spawn["spawn_type"] not in AUTO_SPAWN_TYPES:
                continue
            pointer = spawn["prefab"]
            if not pointer or not pointer[1]:
                continue
            target = (
                source if not pointer[0] else (links or {}).get((source, pointer[0]))
            )
            if target and target not in reached:
                reached.add(target)
                pending.append(target)
    return reached


class PrefabHierarchy:
    """Source-qualified authored hierarchy with PrefabSpawn expansion.

    A spawned prefab is a separate root: its transform chain never
    reaches the model root, so resolving authored parents alone drops
    it (the scanner room fabricator under MapRoomFunctionality). This
    walk follows authored children and, at each active spawner,
    instantiates the plain PrefabSpawn target under its attach parent
    with PrefabSpawnBase transform semantics. Identities are
    (source, PathID) throughout, so a spawned root in another
    serialized source joins by pointer, never by numeric PathID alone.
    Sources load on demand: only the model root source and reachable
    spawn targets are read, never every source merged into a view.

    Each yielded node is one instance: the same spawned prefab under
    two spawners yields two node instances with distinct
    instance_key values (the spawn-edge ancestry), world matrices and
    active chains. A spawn whose target root is already an ancestor
    is a cycle and is not expanded again.
    """

    def __init__(
        self,
        assets,
        links=None,
        kinds=(
            "Transform",
            "RectTransform",
            "GameObject",
            "MeshFilter",
            "SkinnedMeshRenderer",
            "MeshRenderer",
        ),
        mono_behaviours="spawn",
        state=None,
        active_overrides=None,
        root_source=None,
    ):
        self.assets = assets
        self.links = links or {}
        self.kinds = set(kinds)
        self.mono_behaviours = mono_behaviours
        self.state = state or {}
        self.active_overrides = active_overrides or {}
        self.root_source = root_source
        self.loaded_sources = set()
        self.transforms = {}
        self.go_transform = {}
        self.names = {}
        self.parents = {}
        self.children = {}
        self.renderers = {}
        self.components = {}
        self.spawners = {}
        self.mono_components = {}
        self.objects = {}
        self.spawn_instances = 0

    def load_source(self, source):
        if source is None or source in self.loaded_sources:
            return
        self.loaded_sources.add(source)
        for asset_index, (ident, name, kind, src, path) in _assets_by_source(
            self.assets
        ).get(source, []):
            if kind == "GameObject":
                self.names.setdefault((src, ident), name or "")
            if not path:
                continue
            if kind == "MonoBehaviour":
                if self.mono_behaviours is None:
                    continue
                if self.mono_behaviours == "spawn" and name != "PrefabSpawn":
                    continue
                try:
                    text = text_file(path)
                except OSError:
                    continue
                if name == "PrefabSpawn":
                    spawn = parse_prefab_spawn(text)
                    if spawn["owner"] is not None:
                        spawn["ident"] = ident
                        self.spawners.setdefault((src, spawn["owner"]), []).append(
                            spawn
                        )
                if self.mono_behaviours == "all":
                    owner = _spawn_pointer(text, "m_GameObject")
                    if owner and owner[0] == 0:
                        self.mono_components.setdefault(
                            (src, owner[1]), []
                        ).append((ident, name, text))
                continue
            if kind not in self.kinds:
                continue
            try:
                document = json_file(path)
            except ValueError:
                continue
            if kind == "GameObject":
                self.names[(src, ident)] = document.get("m_Name", name or "")
                self.objects[(src, ident)] = document
            elif kind in ("Transform", "RectTransform"):
                go = _owner_path_id(document)
                if go is None:
                    # Stripped/external dependency records have no owner
                    # pointer and cannot be placed in this hierarchy.
                    continue
                tid = (src, ident)
                self.transforms[tid] = document
                self.go_transform[(src, go)] = tid
                father = document.get("m_Father")
                parent = None
                if isinstance(father, dict) and not father.get("m_FileID", 0):
                    try:
                        father_id = int(father.get("m_PathID") or 0)
                    except (TypeError, ValueError):
                        father_id = 0
                    if father_id:
                        parent = (src, father_id)
                # A cross-source father is a stripped instance record,
                # not an authored parent in this view; the node is a
                # separate root unless a PrefabSpawn instantiates it.
                self.parents[tid] = parent
                if parent is not None:
                    self.children.setdefault(parent, []).append(tid)
            if kind in ("MeshRenderer", "SkinnedMeshRenderer"):
                go = _owner_path_id(document)
                if go is not None:
                    self.renderers[(src, go)] = document
            if (
                kind in ("MeshFilter", "SkinnedMeshRenderer")
                and _owner_path_id(document) is not None
                and isinstance(document.get("m_Mesh"), dict)
                and document["m_Mesh"].get("m_PathID")
            ):
                go = (src, _owner_path_id(document))
                self.components.setdefault(go, []).append(
                    (asset_index, kind, document)
                )

    def owner(self, tid):
        return (tid[0], _owner_path_id(self.transforms[tid]))

    def resolve_source(self, source, pointer):
        if not pointer or not pointer[1]:
            return None
        return source if not pointer[0] else self.links.get((source, pointer[0]))

    def authored_active(self, go):
        override = self.active_overrides.get(
            f"{go[0]}|{go[1]}",
            self.active_overrides.get(str(go[1]))
            if go[0] == self.root_source
            else None,
        )
        if override is not None:
            return override is not False
        record = self.state.get(go[0], {}).get(str(go[1]), {})
        return record.get("active") is not False

    def _null_spawn_deactivates(self, go):
        # PrefabSpawnBase.Awake deactivates the spawner GameObject
        # itself when no prefab is specified, whatever the spawn type.
        # An unresolved pointer is not proof of a null prefab; only an
        # explicit zero pointer deactivates.
        return any(
            spawn["prefab"] is not None and not spawn["prefab"][1]
            for spawn in self.spawners.get(go, [])
        )

    def _local_matrix(self, tid):
        document = self.transforms[tid]
        return matrix(
            document["m_LocalPosition"],
            document["m_LocalRotation"],
            document["m_LocalScale"],
        )

    def _attach_context(self, spawn, spawner_source, context):
        """(world, active, family, attach_tid) for attachToParent, or None.

        None means the attach parent cannot be placed in this instance
        (missing, or inside a sibling spawn instance); the spawn is
        skipped rather than placed at an invented transform.
        """
        pointer = spawn["attach"]
        if not pointer or not pointer[1]:
            return None
        target_source = self.resolve_source(spawner_source, pointer)
        if target_source is None:
            return False
        self.load_source(target_source)
        attach_tid = (target_source, pointer[1])
        if attach_tid not in self.transforms:
            return False
        if attach_tid in context:
            world, active, family, family_worlds = context[attach_tid]
            return world, active, family, family_worlds, attach_tid
        chain = []
        tid = attach_tid
        seen = set()
        while tid not in context:
            if tid in seen or tid not in self.transforms:
                return False
            seen.add(tid)
            chain.append(tid)
            tid = self.parents.get(tid)
            if tid is None:
                return False
        world, active, family, family_worlds = context[tid]
        for node_tid in reversed(chain):
            world = multiply(world, self._local_matrix(node_tid))
            go = self.owner(node_tid)
            active = (
                active
                and self.authored_active(go)
                and not self._null_spawn_deactivates(go)
            )
            family = family + (go,)
            family_worlds = family_worlds + (world,)
        return world, active, family, family_worlds, attach_tid

    def walk(self, root_go, root_world):
        """Yield instance nodes below (and including) root_go.

        Node keys: tid, go, world, active, family (GameObjects from
        the model root through attach/spawn edges), lod_chain (names
        below the model root along the spawner path), instance_key,
        layer_override, spawned_root.
        """
        self.load_source(root_go[0])
        root_tid = self.go_transform.get(root_go)
        if root_tid is None:
            return
        # The model root's own authored active flag is not part of
        # renderer visibility: a placed piece root is present by
        # construction, matching the previous resolve() behaviour.
        yield from self._walk(
            root_tid,
            root_world,
            True,
            (root_go,),
            (root_world,),
            (),
            (),
            (root_go,),
            None,
            {root_tid: (root_world, True, (root_go,), (root_world,))},
            False,
            frozenset((root_tid,)),
        )

    def _walk(
        self,
        tid,
        world,
        active,
        family,
        family_worlds,
        lod_chain,
        instance_key,
        ancestry,
        layer_override,
        context,
        spawned_root,
        path_tids,
    ):
        go = self.owner(tid)
        active = active and not self._null_spawn_deactivates(go)
        yield {
            "tid": tid,
            "go": go,
            "world": world,
            "active": active,
            "family": family,
            "family_worlds": family_worlds,
            "lod_chain": lod_chain,
            "instance_key": instance_key,
            "layer_override": layer_override,
            "spawned_root": spawned_root,
        }
        child_context = dict(context)
        child_context[tid] = (world, active, family, family_worlds)
        for child_tid in self.children.get(tid, []):
            if child_tid not in self.transforms or child_tid in path_tids:
                # Authored parent cycle in corrupt/stripped data:
                # stop instead of recursing forever.
                continue
            child_go = self.owner(child_tid)
            child_world = multiply(world, self._local_matrix(child_tid))
            yield from self._walk(
                child_tid,
                child_world,
                active and self.authored_active(child_go),
                family + (child_go,),
                family_worlds + (child_world,),
                lod_chain + (self.names.get(child_go, ""),),
                instance_key,
                ancestry,
                layer_override,
                child_context,
                False,
                path_tids | {child_tid},
            )
        if not active:
            # Awake/Start never run under an inactive spawner, so an
            # automatic spawn there does not instantiate in the
            # authored state this static model represents.
            return
        for spawn in self.spawners.get(go, []):
            if spawn["spawn_type"] not in AUTO_SPAWN_TYPES:
                continue
            target_source = self.resolve_source(go[0], spawn["prefab"])
            if target_source is None:
                continue
            self.load_source(target_source)
            target_go = (target_source, spawn["prefab"][1])
            target_tid = self.go_transform.get(target_go)
            if target_tid is None or target_go in ancestry:
                # Missing target geometry stays absent like a missing
                # mesh; a target already spawning an ancestor is a
                # cycle the game would recurse on, stopped here.
                continue
            attach = self._attach_context(spawn, go[0], child_context)
            if attach is False:
                continue
            if attach is None:
                parent_world, parent_active, parent_family = world, active, family
                parent_family_worlds = family_worlds
                spawn_context = child_context
            else:
                (
                    parent_world,
                    parent_active,
                    parent_family,
                    parent_family_worlds,
                    attach_tid,
                ) = attach
                spawn_context = dict(child_context)
                spawn_context[attach_tid] = (
                    parent_world,
                    parent_active,
                    parent_family,
                    parent_family_worlds,
                )
            self.spawn_instances += 1
            if self.spawn_instances > MAX_SPAWN_INSTANCES:
                raise ValueError(
                    "PrefabSpawn expansion exceeds "
                    f"{MAX_SPAWN_INSTANCES} instances"
                )
            spawned_world = multiply(
                parent_world,
                spawn_local_matrix(
                    spawn, self.transforms[tid], self.transforms[target_tid]
                ),
            )
            if spawn["inherit_layer"]:
                layer = (
                    self.state.get(go[0], {}).get(str(go[1]), {}).get("layer")
                )
            else:
                layer = None
            edge = (
                go[0],
                go[1],
                spawn.get("ident"),
                target_go[0],
                target_go[1],
            )
            yield from self._walk(
                target_tid,
                spawned_world,
                parent_active
                and self.authored_active(target_go)
                and not spawn["deactivate_on_spawn"],
                parent_family + (target_go,),
                parent_family_worlds + (spawned_world,),
                lod_chain + (self.names.get(target_go, ""),),
                instance_key + (edge,),
                ancestry + (target_go,),
                layer,
                spawn_context,
                True,
                path_tids | {target_tid},
            )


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
    state_path = folder / "render-state.json"
    state = json_file(state_path) if state_path.is_file() else {}
    if not isinstance(state, dict):
        state = {}
    hierarchy = PrefabHierarchy(
        assets,
        links,
        state=state,
        active_overrides=active_overrides,
        root_source=source,
    )
    hierarchy.load_source(source)
    root_transform = hierarchy.go_transform.get((source, root))
    if root_transform is None:
        return None
    root_data = hierarchy.transforms[root_transform]
    root_world = (
        matrix({}, {"W": 1}, {"X": 1, "Y": 1, "Z": 1})
        if root_override
        else matrix({}, root_data["m_LocalRotation"], root_data["m_LocalScale"])
    )
    # A surface filter may accept the renderer GameObject name as a
    # second argument (FX x_ exclusion is a renderer-name rule as well
    # as a material-name rule); older one-argument filters keep working.
    filter_takes_go_name = False
    if surface_filter is not None:
        try:
            import inspect

            parameters = inspect.signature(surface_filter).parameters.values()
            filter_takes_go_name = any(
                parameter.kind
                in (parameter.POSITIONAL_ONLY, parameter.POSITIONAL_OR_KEYWORD)
                for parameter in list(parameters)[1:]
            ) or any(
                parameter.kind == parameter.VAR_POSITIONAL
                for parameter in parameters
            )
        except (TypeError, ValueError):
            filter_takes_go_name = False

    material_visibility = {}

    def surface_visible(pointer, component_source, go_name, fx_only=False):
        from model_materials import technical_surface

        if not pointer or not pointer.get("m_PathID"):
            # Preview builds keep rendererless geometry; placed models
            # require a material surface.
            return fx_only
        key = (
            component_source,
            pointer.get("m_FileID", 0),
            pointer["m_PathID"],
            go_name.casefold().startswith("x_"),
            fx_only,
        )
        if key not in material_visibility:
            target = (
                component_source
                if not key[1]
                else (links or {}).get((component_source, key[1]))
            )
            docs = [
                a
                for a in byid.get(key[2], [])
                if a[1] == "Material" and a[2] == target and a[3]
            ]
            doc = json_file(docs[0][3]) if len(docs) == 1 else {}
            material_name = doc.get("m_Name", pointer.get("Name", ""))
            if fx_only:
                # Preview builds historically keep technical surfaces;
                # only the FX x_ rule applies there.
                visible = not (
                    material_name.casefold().startswith("x_")
                    or go_name.casefold().startswith("x_")
                )
            else:
                visible = not technical_surface(
                    material_name,
                    doc.get("m_Shader", {}).get("Name", ""),
                    go_name,
                ) and (
                    surface_filter is None
                    or (
                        surface_filter(doc, go_name)
                        if filter_takes_go_name
                        else surface_filter(doc)
                    )
                )
            material_visibility[key] = visible
        return material_visibility[key]

    def renderer_active(node, go):
        if not node["active"]:
            return False
        renderer = hierarchy.renderers.get(go, {})
        record = state.get(go[0], {}).get(str(renderer.get("m_PathID")), {})
        return record.get("enabled") is not False

    # Walk authored children plus plain PrefabSpawn instances. Sorting
    # component instances by their asset row keeps non-spawn models in
    # exactly the previous component order; spawned duplicates follow
    # in walk order.
    best_lod = {}
    component_instances = []
    sequence = 0
    for node in hierarchy.walk((source, root), root_world):
        go = node["go"]
        go_name = hierarchy.names.get(go, "")
        if go_name.casefold().startswith("x_"):
            # FX renderer (glow/light volume): not a model surface.
            # Children and spawns below it are judged on their own
            # names and materials.
            continue
        for asset_index, _kind, component in hierarchy.components.get(go, []):
            if not renderer_active(node, go):
                continue
            lod_key, level = lod_chain_identity(node["lod_chain"])
            best_lod[lod_key] = min(best_lod.get(lod_key, level), level)
            component_instances.append(
                (
                    asset_index,
                    sequence,
                    component,
                    go,
                    go_name,
                    node["world"],
                    lod_key,
                    level,
                    node["instance_key"],
                )
            )
            sequence += 1
    component_instances.sort(key=lambda item: (item[0], item[1]))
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
    for (
        _asset_index,
        _sequence,
        d,
        go,
        go_name,
        transform,
        key,
        level,
        instance_key,
    ) in component_instances:
        if level != best_lod[key]:
            continue
        component_source = go[0]
        fileid = d["m_Mesh"].get("m_FileID", 0)
        mesh_source = (
            component_source
            if fileid == 0
            else (links or {}).get((component_source, fileid))
        )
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
        posed = None
        for posed_key in (
            f"{component_source}|{d.get('m_PathID')}|{instance_key!r}",
            f"{component_source}|{d.get('m_PathID')}",
            str(d.get("m_PathID")),
        ):
            posed = (posed_vertices or {}).get(posed_key)
            if posed is not None:
                break
        points = []
        uvs = []
        base = vertex_total if root_override else len(vertices)
        submesh = 0
        groups = []
        renderer = hierarchy.renderers.get(go, {})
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
                if not surface_visible(material, component_source, go_name):
                    continue
                if invalid:
                    raise ValueError("Invalid model face")
                face_blocks.append(tris + base)
                if appearance is not None:
                    rows = np.zeros((len(tris), 3, 2))
                    valid = (uv_tris >= 0) & (uv_tris < len(raw_uvs))
                    rows[valid] = raw_uvs[uv_tris[valid]]
                    surface.append(
                        (material, component_source, rows.reshape(-1, 2).tolist())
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
                if not surface_visible(
                    material,
                    component_source,
                    go_name,
                    fx_only=not root_override,
                ):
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
                                "source": component_source,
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
    # Fresh-export shape that last resolved a prefab.  If one export
    # shape systematically produces empty dumps on a given
    # AssetStudio/game combination, learning the working shape from
    # the first records avoids paying every shape for every prefab.
    fresh_shape_preference = {"index": 0}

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
            prefab_bundles.setdefault(
                bundle.name.split(".prefab_", 1)[0].lower(), bundle
            )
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
                return tech, data, []
        sections = []
        scalars = {}
        documents = {}
        unresolved = []
        diagnostics = []

        def export_record(record, bundle):
            stem = record["stem"]
            folder = work / stem
            ensure_dir(folder, parents=True, exist_ok=True)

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
                    run_child(
                        normalize_command(command),
                        env=normalize_env(dict(os.environ, DOTNET_ROLL_FORWARD="Major")),
                        stdout=log,
                        stderr=log,
                        check=True, retry_transient=True, logger=lambda m: print(m, flush=True),
                    )

            attempts = []

            def attempt(dump, label):
                if dump is None:
                    attempts.append({"candidate": label, "reason": "missing"})
                    return None
                if not dump_usable(dump):
                    attempts.append(
                        {
                            "candidate": label,
                            "reason": "unusable-dump",
                            "shape": _dump_shape(dump),
                        }
                    )
                    return None
                try:
                    outcome = read_components(
                        dump,
                        tech,
                        enum[tech],
                        prefab_name=stem,
                        class_id=record.get("id"),
                    )
                except Exception as error:
                    # A dump being materialised/replaced by a parallel
                    # stage, or a truncated retained dump, must not
                    # abort the import or mask a resolving candidate.
                    # Record the exact error: silently swallowing it
                    # left whole imports unresolved with no clue why.
                    attempts.append(
                        {
                            "candidate": label,
                            "reason": "parse-error",
                            "error": f"{type(error).__name__}: {error}"[:300],
                            "shape": _dump_shape(dump),
                        }
                    )
                    return None
                if outcome[0] or outcome[1]:
                    attempts.append({"candidate": label, "reason": "resolved"})
                    return outcome
                attempts.append(
                    {
                        "candidate": label,
                        "reason": "empty-components",
                        "sections": len(outcome[0]),
                        "scalar_components": len(outcome[1]),
                        "shape": _dump_shape(dump),
                    }
                )
                return None

            # Try every candidate dump, not just the first complete
            # one: retained dumps can be stale, partial, or being
            # replaced by a parallel preparation stage (the shared
            # capability-prefabs root is live-written by the map
            # section while this stage reads it), and trusting the
            # first complete-looking one left whole imports with
            # empty scalars while a resolving dump sat beside it.
            candidates = []
            for label, candidate in (
                ("own", folder / "dump"),
                ("existing-complete", existing_dump(stem)),
                ("existing-usable", existing_usable_dump(stem)),
            ):
                if candidate is not None and candidate not in [
                    path for _label, path in candidates
                ]:
                    candidates.append((label, candidate))
            for label, candidate in candidates:
                outcome = attempt(candidate, label)
                if outcome is not None:
                    if candidate == folder / "dump":
                        shutil.rmtree(resolve_path(folder), ignore_errors=True)
                    return outcome, attempts
            if bundle is None:
                attempts.append({"candidate": "fresh", "reason": "no-bundle"})
                return None, attempts
            # No candidate resolved: export the bundle directly,
            # bypassing retained dumps and the shared export cache.
            # One export shape is not trusted: a type-filtered,
            # non-load-all dump can produce an empty/unreadable dump
            # for a bundle whose components live in dependencies, so
            # escalate through load-all and unfiltered shapes until
            # one resolves.  The working shape is remembered for the
            # remaining records.  A scenery bundle with no readable
            # components still records unresolved below instead of
            # aborting the whole import.
            shapes = [
                ("fresh", ["-m", "dump", "-t", PREFAB_DUMP_TYPES]),
                (
                    "fresh-load-all",
                    ["-m", "dump", "--load-all", "-t", PREFAB_DUMP_TYPES],
                ),
                ("fresh-load-all-all-types", ["-m", "dump", "--load-all"]),
            ]
            preferred = fresh_shape_preference["index"]
            order = [preferred] + [
                index for index in range(len(shapes)) if index != preferred
            ]
            try:
                for index in order:
                    label, options = shapes[index]
                    fresh = folder / ("dump-" + label)
                    if fresh.exists():
                        shutil.rmtree(resolve_path(fresh))
                    try:
                        run(options, fresh)
                    except Exception as error:
                        attempts.append(
                            {
                                "candidate": label,
                                "reason": "export-error",
                                "error": (
                                    f"{type(error).__name__}: {error}"
                                )[:300],
                                "assetstudio_log_tail": _log_tail(
                                    work / (stem + ".log")
                                ),
                            }
                        )
                        continue
                    outcome = attempt(fresh, label)
                    if outcome is not None:
                        fresh_shape_preference["index"] = index
                        return outcome, attempts
                    attempts[-1]["assetstudio_log_tail"] = _log_tail(
                        work / (stem + ".log")
                    )
                return None, attempts
            finally:
                shutil.rmtree(resolve_path(folder), ignore_errors=True)

        for record in records:
            stem = record["stem"]
            bundle = prefab_bundles.get(stem)
            # Records sharing a stem (one prefab serving several
            # TechTypes) share its dump folder, which export_record
            # deletes when done; serialise them so one thread cannot
            # delete or re-export a dump another is parsing.  A
            # missing bundle does not preclude resolution from an
            # existing dump.
            with stem_lock(stem):
                outcome, attempts = export_record(record, bundle)
            if outcome is None:
                unresolved.append(stem)
                diagnostics.append(
                    {
                        "tech": tech,
                        "stem": stem,
                        "bundle": bundle.name if bundle else None,
                        "attempts": attempts,
                    }
                )
                continue
            parsed, values, texts = outcome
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
        return tech, data, diagnostics

    result = {"schema_version": 1, "extraction_version": 10, "by_tech": {}}
    all_diagnostics = []
    with concurrent.futures.ThreadPoolExecutor(
        max_workers=cache_key.capped_workers(4)
    ) as pool:
        for completed, (tech, data, diagnostics) in enumerate(
            pool.map(export, sorted(mapping.items())), 1
        ):
            result["by_tech"][tech] = data
            all_diagnostics.extend(diagnostics)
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
        # Reason histogram + bounded samples: the next failure log
        # must show whether bundles were missing, dumps unusable,
        # components empty, or parsing errored, and what a fresh
        # export actually produced -- not just a count.
        reasons = {}
        fresh_attempted = 0
        for diagnostic in all_diagnostics:
            for attempt in diagnostic["attempts"]:
                key = f"{attempt['candidate']}:{attempt['reason']}"
                reasons[key] = reasons.get(key, 0) + 1
                if attempt["candidate"].startswith("fresh"):
                    fresh_attempted += 1
        samples = []
        seen_reasons = set()
        for diagnostic in all_diagnostics:
            final = diagnostic["attempts"][-1]["reason"]
            if final in seen_reasons and len(samples) >= 4:
                continue
            seen_reasons.add(final)
            samples.append(diagnostic)
            if len(samples) >= 12:
                break
        report = {
            "event": "prefab-unresolved",
            "count": len(unresolved),
            "prefabs": unresolved,
            "bundles_found": len(prefab_bundles),
            "records": sum(len(records) for records in mapping.values()),
            "fresh_retry_attempted": fresh_attempted,
            "reasons": reasons,
            "samples": samples,
        }
        (work / "prefab-unresolved-diagnostics.json").write_text(
            json.dumps(
                {**report, "diagnostics": all_diagnostics},
                ensure_ascii=False,
            )
            + "\n",
            encoding="utf-8",
        )
        print(json.dumps(report, ensure_ascii=False), flush=True)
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
