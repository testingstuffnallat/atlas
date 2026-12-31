#!/usr/bin/env python3
"""Import the selected game's Habitat Builder catalog and untextured model geometry.

No game assets or decompiled source are distributed. Code evidence and AssetStudio
exports live only in private import work. Dynamic base cells are assembled from
Base.LoadPieces' generator prefabs, rather than the rendererless builder ghosts.
"""

from import_status import status
import argparse, concurrent.futures, contextlib, hashlib, json, math, os, re
import shutil, struct, subprocess, threading
from pathlib import Path
import numpy as np
from extract_recipes import jsonc, extract as recipes_from_game
from extract_encyclopedia_prefabs import (
    database,
    prefab_map,
    dependency_index,
    prefab_dependencies,
    index as _index_uncached,
    json_file,
    text_file,
    build_model,
    prefab_root,
    read_components,
    scalar,
)
from model_bundle_cache import BundleCache, shared_model_cache
from game_layout import bundle_dir
from game_profile import profile_for_game_root, profile_from_metadata
from addressables_catalog import load_game as load_catalog
from base_planner_textures import write_bindings, combine_materials, export_textures
from base_planner_rules import apply_rules
from base_planner_skin import prepare_skin as _prepare_skin
from fs_utils import ensure_dir, normalize_command, normalize_env, run_child, resolve_path

GROUPS = {
    "BasePieces",
    "ExteriorModules",
    "InteriorPieces",
    "InteriorModules",
    "Miscellaneous",
}
NORMALS = {
    "East": [1, 0, 0],
    "West": [-1, 0, 0],
    "North": [0, 0, 1],
    "South": [0, 0, -1],
    "Above": [0, 1, 0],
    "Below": [0, -1, 0],
}


def corridor_face_slots(walls, directions, faces, center, size, dims):
    """Tag connection caps and append solid-face wall slots.

    Game-authored face inserts (Base.RegisterCorridors): every
    direction with an attachable FaceType is a wall slot. Connection
    caps keep their existing slot indices; solid side/top/bottom
    faces append after. ``faces`` may be empty (no corridor
    definition), leaving caps untagged and adding no slots.
    """
    attachable = ("Window", "Hatch", "Reinforcement", "Planter")
    by_direction = {}
    for f in faces:
        if f["face"] not in ("Solid", "Hole"):
            by_direction.setdefault(f["direction"], [])
            if f["face"] not in by_direction[f["direction"]]:
                by_direction[f["direction"]].append(f["face"])
    for wall, d in zip(walls, directions):
        wall["face_types"] = by_direction.get(d, [])
    for d in ("East", "West", "Above", "Below", "North", "South"):
        if d in directions:
            continue
        types = [t for t in by_direction.get(d, []) if t in attachable]
        if not types:
            continue
        walls.append(
            dict(
                position=[
                    center[i] + NORMALS[d][i] * size[i] * dims[i] * 0.5
                    for i in range(3)
                ],
                normal=NORMALS[d],
                kind="wall",
                face_types=types,
            )
        )
    return walls

def corridor_cap_parts(walls, cap_file):
    """Replaceable cap geometry aligned with wall slot indices.

    Only connection faces carry a CorridorCap. Solid side/top/bottom
    wall slots get a placeholder so later wall indices stay aligned;
    their authored panels arrive separately as corridor panels.
    """
    yaw = {(0, 0, 1): 0, (1, 0, 0): 90, (0, 0, -1): 180, (-1, 0, 0): 270}
    return [
        (cap_file, [0, 0, 0], yaw[tuple(w["normal"])])
        if w.get("kind") == "connection"
        else (None, [0, 0, 0], 0)
        for w in walls
    ]


# --- Import-speed helpers -------------------------------------------------
# A cold import builds ~263 per-model views over the same ~38 prepared
# bundle batches.  BundleCache.view() rewrote the merged asset/mesh/render
# JSON for every model and every consumer (build_model, physics, skin,
# read_components, source_links, ...) re-parsed the multi-MB asset index:
# roughly 1,600 parses.  The helpers below merge each distinct dependency
# set once in memory, materialise the exact same view files as hard links
# to one shared copy per distinct view, and serve index() from the merged
# rows.  Consumers in sibling modules bind `index` at import time, so
# extract() installs the cached function into those modules for its
# duration and restores the originals afterwards; no sibling file changes.

_index_lock = threading.Lock()
_index_cache = {}
_view_rows = {}


def _index_stat(folder):
    for name in ("asset-index.json", "assets.xml"):
        try:
            stat = (folder / name).stat()
        except OSError:
            continue
        return (name, stat.st_mtime_ns, stat.st_size)
    return None


def index(folder):
    """Cached extract_encyclopedia_prefabs.index; rows are read-only.

    Keyed by folder plus the index file's mtime/size, so a rewritten view
    is re-parsed.  Views merged by _ViewStore are registered up front and
    never touch the JSON parser at all.
    """
    folder = Path(folder)
    key = os.path.normpath(str(folder))
    stat = _index_stat(folder)
    if stat is not None:
        with _index_lock:
            hit = _view_rows.get(key) or _index_cache.get(key)
            if hit is not None and hit[0] == stat:
                return hit[1]
    rows = _index_uncached(folder)
    if stat is not None:
        with _index_lock:
            _index_cache[key] = (stat, rows)
    return rows


def _register_view_rows(folder, rows):
    stat = _index_stat(folder)
    if stat is not None:
        with _index_lock:
            _view_rows[os.path.normpath(str(folder))] = (stat, rows)


@contextlib.contextmanager
def _installed_index_cache():
    import base_planner_physics
    import base_planner_skin
    import extract_encyclopedia_prefabs

    # base_planner_textures imports index from extract_encyclopedia_prefabs
    # at call time, so patching that module covers texture export too.
    modules = [
        extract_encyclopedia_prefabs,
        base_planner_physics,
        base_planner_skin,
    ]
    saved = [(module, module.index) for module in modules]
    with _index_lock:
        _index_cache.clear()
        _view_rows.clear()
    for module in modules:
        module.index = index
    try:
        yield
    finally:
        for module, original in saved:
            module.index = original
        with _index_lock:
            _index_cache.clear()
            _view_rows.clear()


def _link_or_copy(shared, destination):
    try:
        destination.unlink()
    except FileNotFoundError:
        pass
    try:
        os.link(shared, destination)
    except OSError:
        shutil.copy2(shared, destination)


class _ViewStore:
    """In-memory merged views, materialised as shared hard-linked files.

    Merging replicates BundleCache.view() exactly (same batch de-dup by
    identity, same overwrite order, same primary-first row order), so the
    view files are byte-identical to the per-model writes they replace;
    models sharing a dependency set and primary source share one copy.
    """

    def __init__(self, work):
        self.root = work / "view-files"
        # Shared files are keyed by in-process batch identity; never reuse
        # a previous run's copies.  Unlinking them leaves hard-linked view
        # folders from that run intact.
        shutil.rmtree(resolve_path(self.root), ignore_errors=True)
        ensure_dir(self.root, parents=True, exist_ok=True)
        self._lock = threading.Lock()
        self._views = {}
        self._converted = {}
        self._counter = 0

    def _converted_rows(self, data):
        """Batch rows with Path objects, converted once per prepared batch."""
        with self._lock:
            hit = self._converted.get(id(data))
            if hit is not None and hit[0] is data:
                return hit[1]
        rows = [
            (ident, name, kind, source, Path(path) if path else None)
            for ident, name, kind, source, path in data[0]
        ]
        with self._lock:
            self._converted[id(data)] = (data, rows)
        return rows

    def materialise(self, cache, names, folder, prefab=None):
        """Return (source_links, primary) for one model's view folder."""
        containers = {}
        batches = []
        seen = set()
        for name in names:
            data = cache.entries.get(name)
            if data is None or id(data) in seen:
                continue
            seen.add(id(data))
            batches.append(data)
            containers.update(data[3])
        primary = next(
            (
                src
                for path, src in containers.items()
                if prefab and path.endswith("/" + prefab.lower())
            ),
            None,
        )
        key = (tuple(id(data) for data in batches), primary)
        with self._lock:
            view = self._views.get(key)
        if view is None:
            # Merge only on first sight of this dependency set; repeat
            # models reuse the merged rows and shared files.  Merging
            # runs outside the lock so distinct views build in parallel;
            # a racing duplicate merge is discarded.
            assets = {}
            meshes = {}
            refs = {}
            for data in batches:
                _items, geometry, links, _paths = data
                for row in self._converted_rows(data):
                    assets[(row[3], row[0])] = row
                meshes.update(geometry)
                refs.update(links)
            ordered = sorted(assets.values(), key=lambda row: row[3] != primary)
            with self._lock:
                view = self._views.get(key)
                if view is None:
                    self._counter += 1
                    stem = "view-%04d" % self._counter
                    files = {}
                    payloads = (
                        (
                            "asset-index.json",
                            [
                                (
                                    ident,
                                    name,
                                    kind,
                                    source,
                                    str(path) if path else None,
                                )
                                for ident, name, kind, source, path in ordered
                            ],
                        ),
                        ("mesh-index.json", meshes),
                        (
                            "render-state.json",
                            {primary: cache.render_states.get(primary, {})},
                        ),
                    )
                    for suffix, payload in payloads:
                        shared = self.root / (stem + "-" + suffix)
                        shared.write_text(json.dumps(payload), encoding="utf-8")
                        files[suffix] = shared
                    view = (ordered, files, _source_links(ordered, refs), primary)
                    self._views[key] = view
        ordered, files, links, primary = view
        ensure_dir(folder, parents=True, exist_ok=True)
        for suffix, shared in files.items():
            _link_or_copy(shared, folder / suffix)
        if primary:
            (folder / "primary-source").write_text(primary, encoding="utf-8")
        else:
            # BundleCache.view() left a stale primary-source behind when a
            # reused folder lost its primary; do not resurrect it.
            try:
                (folder / "primary-source").unlink()
            except FileNotFoundError:
                pass
        _register_view_rows(folder, ordered)
        return links, primary


def _source_links(rows, document):
    """source_links() over already-merged rows instead of a folder."""
    sources = {row[3] for row in rows}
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


def _worker_count(scheduled=False):
    """Model/assembly threads; ATLAS_BASE_PLANNER_WORKERS overrides for A/B.

    Scheduled alongside the map, cap at 3: terrain meshers, catalog
    and sibling sections already saturate the machine, and 6 base
    planner workers measurably starved terrain (2m41s warm alone vs
    7m+ cold with everything competing).
    """
    raw = os.environ.get("ATLAS_BASE_PLANNER_WORKERS")
    if raw:
        try:
            return max(1, min(8, int(raw)))
        except ValueError:
            pass
    cap = 3 if scheduled else 6
    return max(1, min(cap, (os.cpu_count() or 2) // 2))


def _parallel_map(fn, items, workers, progress=None):
    """Map fn over items on a thread pool, preserving input order.

    The model loops are file/JSON/subprocess bound, so threads overlap
    the Windows per-file penalty without pickling views to processes.
    Results are returned (and applied by callers) in input order however
    they finish, keeping output byte-identical to the serial loops.
    progress(completed, item, result, error) runs on the calling thread.
    On failure, pending items are cancelled and the earliest input
    item's error is raised.
    """
    items = list(items)
    if workers <= 1 or len(items) <= 1:
        results = []
        for completed, item in enumerate(items, 1):
            try:
                result = fn(item)
            except BaseException as error:
                if progress:
                    progress(completed, item, None, error)
                raise
            results.append(result)
            if progress:
                progress(completed, item, result, None)
        return results
    results = [None] * len(items)
    errors = {}
    with concurrent.futures.ThreadPoolExecutor(
        max_workers=min(workers, len(items))
    ) as pool:
        futures = {pool.submit(fn, item): i for i, item in enumerate(items)}
        completed = 0
        for future in concurrent.futures.as_completed(futures):
            i = futures[future]
            if future.cancelled():
                continue
            completed += 1
            try:
                results[i] = future.result()
            except BaseException as error:
                errors[i] = error
                for pending in futures:
                    pending.cancel()
                if progress:
                    progress(completed, items[i], None, error)
            else:
                if progress:
                    progress(completed, items[i], results[i], None)
    if errors:
        raise errors[min(errors)]
    return results


def _prepare_bundles(cache, names, workers, factory=None):
    """Prepare bundle batches with up to `workers` batches in flight.

    BundleCache.prepare() runs two batch workers; calling it once per
    disjoint set of batch groups (each call seeing the full name list
    as its universe, so batch grouping and cache keys are unchanged)
    raises that to four without touching model_bundle_cache.  Each call
    gets its own BundleCache over the same root, so no cache object is
    mutated concurrently; entries are merged afterwards.  Progress
    events report each call's own batch count.
    """
    names = list(names)
    if workers <= 2:
        cache.prepare(names)
        return
    groups = cache.groups_for(names)
    calls = min((workers + 1) // 2, len(groups))
    if calls <= 1:
        cache.prepare(names)
        return
    assigned = [[] for _ in range(calls)]
    for i, group in enumerate(groups):
        assigned[i % calls].extend(path.name for path in group)
    factory = factory or BundleCache

    def prepare_one(assigned_names):
        part = factory(
            cache.root,
            cache.bundles,
            cache.assetstudio,
            cache.dotnet,
            cache.managed,
            cache.schema_probe,
            extra_dump_types=cache.dump_types,
            canonical=cache.canonical,
        )
        part.prepare(assigned_names, names)
        return part

    for part in _parallel_map(prepare_one, assigned, calls):
        cache.entries.update(part.entries)
        cache.render_states.update(part.render_states)
        cache.groups.extend(part.groups)


_skin_locks = {}
_skin_locks_guard = threading.Lock()


def prepare_skin(args, folder, root_override, links=None):
    """prepare_skin with its shared skin-state file creation serialised.

    Models sharing a staged bundle derive the same skin-state path; in
    parallel they would spawn duplicate SchemaProbe processes writing
    that file.  Only models with a boneless SkinnedMeshRenderer can
    reach the spawn, so the common rigid path stays lock-free.
    """
    _root, source = root_override
    rows = [row for row in index(folder) if row[3] == source and row[4]]
    skinned = False
    for _ident, _name, kind, _src, path in rows:
        if kind != "SkinnedMeshRenderer":
            continue
        try:
            doc = json_file(path)
        except (ValueError, OSError):
            skinned = True  # let the real implementation report it
            break
        if not doc.get("m_Bones"):
            skinned = True
            break
    if not skinned:
        return {}
    primary_path = rows[0][4]
    dump = next((p for p in primary_path.parents if p.name == "dump"), None)
    key = (
        (str(dump.parent), primary_path.parent.parent.name)
        if dump is not None
        else (str(folder), source)
    )
    with _skin_locks_guard:
        lock = _skin_locks.setdefault(key, threading.Lock())
    with lock:
        return _prepare_skin(args, folder, root_override, links)


def block(text, pattern):
    match = re.search(pattern, text)
    if not match:
        raise ValueError("Required game definition missing: " + pattern)
    start = text.index("{", match.end())
    depth = 1
    i = start + 1
    while depth and i < len(text):
        depth += (text[i] == "{") - (text[i] == "}")
        i += 1
    if depth:
        raise ValueError("Unbalanced game definition")
    return text[start + 1 : i - 1]


def enumeration(text, name):
    body = block(text, r"\benum " + name + r"\b")
    result = {}
    n = 0
    for token in body.split(","):
        found = re.search(r"(\w+)\s*(?:=\s*(\d+))?\s*$", token.strip())
        if found:
            if found[2]:
                n = int(found[2])
            result[found[1]] = n
            n += 1
    return result


def number(text):
    text = re.sub(r"(?<=\d)f\b", "", text.strip())
    if not re.fullmatch(r"[\d. +*/()\-]+", text):
        raise ValueError("Unsupported numeric expression " + text)
    return float(eval(text, {"__builtins__": {}}, {}))


def catalog_order(craft):
    """Preserve authored group/category and TechType order, including furniture."""
    match = re.search(r"HashSet<TechType> (?:blacklist|exclusionList)\b(.*?);", craft, re.S)
    blacklist = set(re.findall(r"TechType\.(\w+)", match[1])) if match else set()
    # CraftData is not guaranteed to be one entry per line, nor to place
    # its catalogue before the exclusion set. Remove that set, then scan
    # every group/category/type token in authored order so entries sharing
    # a line, or following the set, are not dropped.
    source = re.sub(
        r"HashSet<TechType> (?:blacklist|exclusionList)\b.*?;",
        "",
        craft,
        flags=re.S,
    )
    group = category = None
    rows = []
    for kind, name in re.findall(r"Tech(Group|Category|Type)\.(\w+)", source):
        if kind == "Group":
            group = name
        elif kind == "Category":
            category = name
        elif group in GROUPS and name not in blacklist:
            rows.append((name, group, category))
    return rows


def cell_dimensions(base):
    body = block(base, r"\bCellSize\s*=")
    result = []
    for token in re.findall(r"Int3\.zero|new Int3\(([^)]*)\)", body):
        values = [int(v.strip()) for v in token.split(",")] if token else [0, 0, 0]
        result.append(values * 3 if len(values) == 1 else values)
    enums = enumeration(base, "CellType")
    return {key: result[n] for key, n in enums.items() if n < len(result)}


def face_records(base, name, size):
    body = block(base, r"\b" + name + r"\s*=")
    rows = []
    cx = (
        float(re.search(r"kRoomDiagonalOffsetX = cellSize.x \* ([\d.]+)f", base)[1])
        * size[0]
    )
    cz = (
        float(re.search(r"kRoomDiagonalOffsetZ = cellSize.z \* ([\d.]+)f", base)[1])
        * size[2]
    )
    for line in body.splitlines():
        m = re.search(r"new RoomFace\((\d+), (\d+), Direction\.(\w+), ([\d.]+)f", line)
        if not m or m[3] not in ("East", "West", "North", "South"):
            continue
        cell = [int(m[1]), 0, int(m[2])]
        offset = [0.0, 0.0, 0.0]
        v = re.search(r"new Vector3\(([^)]*)\)", line)
        if v:
            expressions = (
                v[1]
                .replace("kRoomDiagonalOffsetX", str(cx))
                .replace("kRoomDiagonalOffsetZ", str(cz))
            )
            offset = [number(t) for t in expressions.split(",")]
        # Central module faces follow the outer faces; omit these from wall slots.
        if name == "roomFaces" and len(rows) >= 8:
            break
        if name == "largeRoomFaces" and len(rows) >= 10:
            break
        rows.append(
            dict(
                cell=cell,
                position=[cell[i] * size[i] + offset[i] for i in range(3)],
                normal=NORMALS[m[3]],
                kind="connection",
                rotation=float(m[4]),
            )
        )
    return rows


def cell_face_records(base, cell, size):
    """Read optional cell faces by this build's enum ordinal, not fixed indexes."""
    table = block(base, r"\bfaceDefs\s*=")
    entries, start, depth = [], 0, 0
    for i, ch in enumerate(table):
        depth += (ch == "{") - (ch == "}")
        if ch == "," and depth == 0:
            entries.append(table[start:i].strip())
            start = i + 1
    if table[start:].strip():
        entries.append(table[start:].strip())
    ordinal = enumeration(base, "CellType").get(cell)
    if ordinal is None or ordinal >= len(entries):
        return []
    rows = []
    for x, y, z, direction, face in re.findall(
        r"new FaceDef\((\d+), (\d+), (\d+), Direction\.(\w+), FaceType\.(\w+)\)",
        entries[ordinal],
    ):
        if direction not in ("North", "East", "South", "West") or face != "Solid":
            continue
        grid = [int(x), int(y), int(z)]
        rows.append(
            dict(
                cell=grid,
                position=[grid[i] * size[i] for i in range(3)],
                normal=NORMALS[direction],
                kind="connection",
                rotation={"North": 90, "East": 0, "South": 270, "West": 180}[direction],
            )
        )
    return rows


def corridor_definitions(base):
    """Read each authored shape's face inserts instead of guessing its openings.

    Base.RegisterCorridors supplies the closed side/top/bottom panels separately
    from the shell. BuildCorridorGeometry also spawns matching interior covers.
    """
    body = block(base, r"private static void RegisterCorridors\(")
    declarations = list(
        re.finditer(
            r"CorridorDef (\w+) = new CorridorDef\(Piece\.(\w+), Piece\.(\w+), Piece\.(\w+), TechType\.(\w+)\);",
            body,
        )
    )
    result = {}
    for index, match in enumerate(declarations):
        text = body[
            match.end() : declarations[index + 1].start()
            if index + 1 < len(declarations)
            else len(body)
        ]
        faces = []
        for face in re.finditer(
            re.escape(match[1])
            + r"\.SetFace\(Direction\.(\w+), FaceType\.(\w+), Piece\.(\w+), (Vector3\.zero|new Vector3\([^)]*\))\);",
            text,
        ):
            angle = (
                0.0
                if face[4] == "Vector3.zero"
                else number(face[4][len("new Vector3(") : -1].split(",")[1])
            )
            faces.append(
                dict(direction=face[1], face=face[2], piece=face[3], yaw=angle)
            )
        result[match[5]] = dict(
            shell=match[2], support=match[3], adjustable_support=match[4], faces=faces
        )
    if not result:
        raise ValueError("No authored corridor definitions found")
    return result


def horizontal_faces(base, name, size):
    """Solid covers fill the authored ladder/module holes in room floors."""
    rows = []
    for line in block(base, r"\b" + name + r"\s*=").splitlines():
        m = re.search(
            r"new RoomFace\((\d+), (\d+), Direction\.(Above|Below), ([\d.]+)f", line
        )
        if not m or (m[1] == "0" and m[2] == "0" and m[3] == "Above"):
            continue
        cell = [int(m[1]), 0, int(m[2])]
        offset = [0.0, 0.0, 0.0]
        v = re.search(r"new Vector3\(([^)]*)\)", line)
        if v:
            offset = [number(t) for t in v[1].split(",")]
        rows.append(
            dict(
                cell=cell,
                position=[cell[i] * size[i] + offset[i] for i in range(3)],
                direction=m[3],
                rotation=float(m[4]),
            )
        )
    return rows


def ladder_mesh_parts(model_paths, size):
    """Built ladder geometry by parent cell type.

    A ladder is not one generator piece: Base.Build*Geometry spawns a
    Top piece for the lower cell's Above face and a Bottom piece for
    the upper cell's Below face. The Habitat Builder ghost prefab is a
    single untextured model, which is why ladders imported from it
    render white. Each variant therefore combines both authored
    halves, anchored at the lower cell with the upper half one layer
    up; the planner shifts the combined mesh down a layer when the
    attachment's parent is the upper room instead.
    """
    variants = {}
    for owner, top, bottom in (
        ("Room", "RoomLadderTop", "RoomLadderBottom"),
        ("LargeRoom", "LargeRoomLadderTop", "LargeRoomLadderBottom"),
        # Every corridor shape's ladder faces resolve to the same two
        # prefabs (BaseCorridorLadderTop/Bottom) in LoadPieces.
        ("Corridor", "CorridorIShapeLadderTop", "CorridorIShapeLadderBottom"),
    ):
        if top in model_paths and bottom in model_paths:
            variants[owner] = [
                (model_paths[top], [0, 0, 0], 0),
                (model_paths[bottom], [0, size[1], 0], 0),
            ]
    return variants


def append_wall_geometry(geometry, parts):
    """Append replaceable wall geometry and return its first index.

    Wall parts are not always the final geometry entries: the Below Zero
    Control Room appends its module geometry after both cover sides.
    Deriving the wall range from the end therefore labels one cover as
    fixed geometry and the module as a wall, which puts the connection
    collar on the wrong side in the planner.
    """
    start = len(geometry)
    geometry.extend(parts)
    return start


def construction_root(folder, tech, numeric, hierarchy):
    """Derived Constructable components take precedence over duplicate child names.

    A Spotlight has a disabled child also named Spotlight; selecting that child
    loses the actual stand/head meshes. The serialized BaseSpotLight component
    on the prefab root is the authoritative construction identity.
    """
    assets = index(folder)
    source = (folder / "primary-source").read_text(encoding="utf-8-sig")
    primary = [row for row in assets if row[3] == source]

    for _, name, kind, _, path in primary:
        if (
            kind == "MonoBehaviour"
            and path
            and name in hierarchy.get("Constructable", [])
        ):
            text = text_file(path)
            if scalar(text, "techType") == numeric:
                m = re.search(
                    r"PPtr<GameObject> m_GameObject\s+int m_FileID = 0\s+SInt64 m_PathID = (-?\d+)",
                    text,
                )
                if m:
                    return int(m[1]), source
    return prefab_root(primary, tech, numeric)


_mesh_cache = {}
_mesh_lock = threading.Lock()


def _mesh_arrays(path):
    """Cached part geometry; callers must not mutate the arrays."""
    stat = path.stat()
    key = (str(path), stat.st_mtime_ns, stat.st_size)
    with _mesh_lock:
        hit = _mesh_cache.get(key)
    if hit is None:
        data = path.read_bytes()
        if data[:8] != b"ATLAS3D1":
            raise ValueError("Unexpected model format")
        n, c = struct.unpack_from("<II", data, 8)
        hit = (
            np.frombuffer(data, dtype="<f4", count=n * 6, offset=40)
            .reshape(-1, 6)
            .copy(),
            np.frombuffer(data, dtype="<u4", count=c, offset=40 + n * 24).copy(),
        )
        with _mesh_lock:
            if len(_mesh_cache) >= 512:
                _mesh_cache.clear()
            _mesh_cache[key] = hit
    return hit


def read_mesh(path):
    """Parsed part geometry, cached; covers/supports repeat across pieces.

    Callers mutate the returned points, so each call gets copies.
    """
    points, faces = _mesh_arrays(path)
    return points.copy(), faces.copy()


_combine_locks = {}
_combine_locks_guard = threading.Lock()


def combine(parts, path):
    # A few outputs (partition meshes) are assembled by two pieces;
    # serialise writers of the same path, parallelise everything else.
    with _combine_locks_guard:
        lock = _combine_locks.setdefault(str(path), threading.Lock())
    with lock:
        return _combine(parts, path)


def _combine(parts, path):
    vertices = []
    indices = []
    offset = 0
    for file, position, yaw in parts:
        if not file or not file.is_file():
            continue
        points, faces = _mesh_arrays(file)
        if yaw % 360 == 0 and not any(position):
            # Identity placement: concatenate copies, cache stays intact.
            vertices.append(points)
        else:
            angle = math.radians(yaw)
            c, s = math.cos(angle), math.sin(angle)
            rotation = np.array(
                [[c, 0, s], [0, 1, 0], [-s, 0, c]], dtype=np.float32
            )
            moved = points.astype(np.float64)
            moved[:, :3] = points[:, :3] @ rotation.T + np.array(position)
            moved[:, 3:] = points[:, 3:] @ rotation.T
            vertices.append(moved)
        indices.append(faces + offset)
        offset += len(points)
    if not vertices:
        return None
    v = np.concatenate(vertices)
    i = np.concatenate(indices)
    bounds = [*v[:, :3].min(axis=0).tolist(), *v[:, :3].max(axis=0).tolist()]
    ensure_dir(path.parent, parents=True, exist_ok=True)
    payload = (
        b"ATLAS3D1"
        + struct.pack("<II6f", len(v), len(i), *bounds)
        + v.astype("<f4").tobytes()
        + i.astype("<u4").tobytes()
    )
    path.write_bytes(payload)
    combine_materials(
        parts,
        path,
        model_sha256=hashlib.sha256(payload).hexdigest(),
        model_count=len(i),
    )
    return bounds


# Bump whenever floorplan generation or its record shape changes.
# Atlas compares this with its expected version and marks an older
# Builder Catalogue Stale instead of drawing missing/noisy shapes.
FLOORPLAN_VERSION = 5


def interior_hole_role(stem):
    """Role for authored interior top/bottom hole shells.

    Large-room hole pieces are keyed by the WaterPark centre-cell
    mask (Base.largeRoomInteriorTopPieces: 3, 6, 12, 15)."""
    masks = {"1": 3, "2": 6, "3": 12, "4": 15}
    side = "roof" if "TopHole" in stem else "floor"
    suffix = stem.rsplit("Hole", 1)[-1]
    if suffix in masks:
        return f"interior_{side}_hole_{masks[suffix]}"
    return f"interior_{side}_hole"
# Decorative strips beside a structural silhouette (for example the
# eight 0.20-0.24 m2 Large Room strips beside its 361 m2 outline) are
# not floorplan features. The largest polygon is always retained, so
# genuinely small exterior components keep their only footprint.
FLOORPLAN_MIN_SECONDARY_AREA = 0.35
FLOORPLAN_MIN_SECONDARY_FRACTION = 0.02
# Near-zero holes are mesh seams. Real openings are far larger; the
# Vertical Connector opening in the current catalogue is 0.802 m2.
FLOORPLAN_MIN_HOLE_AREA = 0.10


def floorplan_class(group, kind, tech="", face_type=""):
    """Explicit floorplan visibility class.

    Base cells are structural even if a Below Zero catalogue groups
    them differently. Exterior placements and the protruding hatch
    are exterior and always shown. Everything else, including
    windows, reinforcement, planters, glass domes, bulkheads and
    ladders, is interior and shown only by Show Interior. This is
    deliberately separate from planner Interior-panel membership.
    """
    if tech == "BaseHatch" or face_type == "Hatch":
        return "exterior"
    if kind == "base_cell":
        return "structural"
    if kind == "exterior":
        return "exterior"
    return "interior"


def floorplan_piece(group, kind, tech="", face_type=""):
    """Always-shown structural/exterior floorplan pieces."""
    return floorplan_class(group, kind, tech, face_type) != "interior"


def interior_floorplan_piece(group, kind, tech="", face_type=""):
    return floorplan_class(group, kind, tech, face_type) == "interior"


def _ring_area(points):
    return abs(
        sum(
            a[0] * b[1] - b[0] * a[1]
            for a, b in zip(points, points[1:] + points[:1])
        )
        / 2.0
    )


def _floorplan_ring(coords):
    """Round and sanitise one ring without changing its silhouette.

    Duplicate/closing points, near-zero segments, collinear points and
    backtracking spikes are removed. Those points are harmless in a
    polygon record but produced long stroke spikes when the outline
    was drawn as one joined path.
    """
    points = []
    for x, z in coords:
        point = [round(float(x), 3), round(float(z), 3)]
        if not all(math.isfinite(value) for value in point):
            return []
        if not points or math.dist(point, points[-1]) > 0.005:
            points.append(point)
    if len(points) > 1 and math.dist(points[0], points[-1]) <= 0.005:
        points.pop()

    changed = True
    while changed and len(points) > 3:
        changed = False
        kept = []
        for index, point in enumerate(points):
            previous = points[index - 1]
            following = points[(index + 1) % len(points)]
            if math.dist(previous, following) <= 0.005:
                changed = True
                continue
            edge = [following[0] - previous[0], following[1] - previous[1]]
            length2 = edge[0] * edge[0] + edge[1] * edge[1]
            if length2 <= 0.005**2:
                changed = True
                continue
            fraction = (
                (point[0] - previous[0]) * edge[0]
                + (point[1] - previous[1]) * edge[1]
            ) / length2
            distance = abs(
                edge[0] * (point[1] - previous[1])
                - edge[1] * (point[0] - previous[0])
            ) / math.sqrt(length2)
            if 0.0 <= fraction <= 1.0 and distance <= 0.002:
                changed = True
                continue
            kept.append(point)
        points = kept
    return points if len(points) >= 3 and _ring_area(points) > 1e-9 else []


def _clean_floorplan_polygons(polygons):
    records = []
    for polygon in polygons:
        if polygon.is_empty or not polygon.is_valid or polygon.area <= 0:
            continue
        exterior = _floorplan_ring(polygon.exterior.coords)
        if not exterior:
            continue
        holes = []
        for hole in polygon.interiors:
            ring = _floorplan_ring(hole.coords)
            if ring and _ring_area(ring) >= FLOORPLAN_MIN_HOLE_AREA:
                holes.append(ring)
        records.append({"exterior": exterior, "holes": holes})
    if not records:
        return []
    largest = max(_ring_area(record["exterior"]) for record in records)
    records = [
        record
        for record in records
        if _ring_area(record["exterior"]) == largest
        or _ring_area(record["exterior"]) >= FLOORPLAN_MIN_SECONDARY_AREA
        or _ring_area(record["exterior"])
        >= largest * FLOORPLAN_MIN_SECONDARY_FRACTION
    ]
    records.sort(
        key=lambda record: (
            -_ring_area(record["exterior"]),
            min(point[0] for point in record["exterior"]),
            min(point[1] for point in record["exterior"]),
        )
    )
    return records


def floorplan_from_geometry(parts, ports=()):
    """Project assembled model triangles down and union their silhouette.

    This is the actual top-down outline, not a bounding box: round
    rooms stay round, corridor arms stay narrow and a moonpool ring
    keeps its opening in the silhouette. Support legs are excluded by
    the caller, matching the planner bounds. Tiny decorative polygons
    and mesh-seam holes are removed by the documented thresholds
    above; the largest polygon is always retained.
    """
    from shapely import Polygon, union_all
    from shapely.geometry import MultiPolygon

    triangles = []
    y_min = math.inf
    y_max = -math.inf
    for file, position, yaw in parts:
        if not file or not file.is_file():
            continue
        points, faces = _mesh_arrays(file)
        if len(points) == 0 or len(faces) < 3:
            continue
        angle = math.radians(yaw)
        c, s = math.cos(angle), math.sin(angle)
        rotation = np.array([[c, 0, s], [0, 1, 0], [-s, 0, c]], dtype=np.float64)
        moved = points[:, :3].astype(np.float64) @ rotation.T + np.array(position)
        finite = np.isfinite(moved).all(axis=1)
        if not finite.any():
            continue
        y_min = min(y_min, float(moved[finite, 1].min()))
        y_max = max(y_max, float(moved[finite, 1].max()))
        tris = moved[faces.reshape(-1, 3)]
        # Degenerate/vertical triangles have no top-down area. Keeping
        # them would make Shapely repair thousands of slivers for no
        # change to the silhouette.
        xz = tris[:, :, [0, 2]]
        area2 = np.abs(
            (xz[:, 1, 0] - xz[:, 0, 0]) * (xz[:, 2, 1] - xz[:, 0, 1])
            - (xz[:, 1, 1] - xz[:, 0, 1]) * (xz[:, 2, 0] - xz[:, 0, 0])
        )
        usable = np.isfinite(xz).all(axis=(1, 2)) & (area2 > 1e-7)
        triangles.extend(Polygon(triangle) for triangle in xz[usable])
    if not triangles:
        return {"polygons": [], "ports": [], "y_bounds": [0.0, 0.0]}
    shape = union_all(triangles)
    if not shape.is_valid:
        shape = shape.buffer(0)
    # A small tolerance removes mesh tessellation steps while keeping
    # authored curves and narrow exterior components recognisable.
    shape = shape.simplify(0.025, preserve_topology=True)
    if not shape.is_valid:
        shape = shape.buffer(0)
    polygons = (
        list(shape.geoms)
        if isinstance(shape, MultiPolygon)
        else [shape]
        if shape.geom_type == "Polygon"
        else [geom for geom in getattr(shape, "geoms", []) if geom.geom_type == "Polygon"]
    )
    return {
        "polygons": _clean_floorplan_polygons(polygons),
        "ports": [dict(port) for port in ports],
        "y_bounds": [
            round(y_min, 3) if math.isfinite(y_min) else 0.0,
            round(y_max, 3) if math.isfinite(y_max) else 0.0,
        ],
    }


def _validate_floorplan_record(record, name, tech, label, bounds=None, cells=None):
    """Validate one record with the same caps Rust Floorplan::is_valid uses."""
    if not isinstance(record, dict):
        raise ValueError(
            f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
            f"missing {label} record"
        )
    polygons = record.get("polygons") or []
    ports = record.get("ports") or []
    y_bounds = record.get("y_bounds") or []
    if len(polygons) > 64 or len(ports) > 64:
        raise ValueError(
            f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
            f"{label} exceeds polygon/port limits"
        )
    if (
        len(y_bounds) != 2
        or not all(math.isfinite(float(value)) for value in y_bounds)
        or y_bounds[0] > y_bounds[1]
    ):
        raise ValueError(
            f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
            f"invalid {label} vertical bounds"
        )
    points = []
    polygon_count = 0
    hole_count = 0
    for polygon in polygons:
        exterior = polygon.get("exterior") or []
        holes = polygon.get("holes") or []
        if (
            len(exterior) < 3
            or len(exterior) > 2048
            or len(holes) > 64
            or _ring_area(exterior) <= 0
        ):
            raise ValueError(
                f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                f"invalid {label} footprint polygon"
            )
        for hole in holes:
            if (
                len(hole) < 3
                or len(hole) > 2048
                or _ring_area(hole) < FLOORPLAN_MIN_HOLE_AREA
            ):
                raise ValueError(
                    f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                    f"invalid {label} footprint hole"
                )
            points.extend(hole)
            hole_count += 1
        points.extend(exterior)
        polygon_count += 1
    if points and not all(
        len(point) == 2 and all(math.isfinite(float(value)) for value in point)
        for point in points
    ):
        raise ValueError(
            f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
            f"non-finite {label} footprint"
        )
    for port in ports:
        position = port.get("position") or []
        normal = port.get("normal") or []
        if (
            len(position) != 3
            or len(normal) != 3
            or not all(math.isfinite(float(value)) for value in [*position, *normal])
            or not any(float(value) != 0 for value in normal)
        ):
            raise ValueError(
                f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                f"invalid {label} connection port"
            )
    if points and bounds and len(bounds) == 6 and any(
        abs(float(v)) > 1e-9 for v in bounds
    ):
        allowance = 0.05
        if (
            min(point[0] for point in points) < bounds[0] - allowance
            or min(point[1] for point in points) < bounds[2] - allowance
            or max(point[0] for point in points) > bounds[3] + allowance
            or max(point[1] for point in points) > bounds[5] + allowance
        ):
            raise ValueError(
                f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                f"{label} footprint lies outside assembled model bounds"
            )
    if points and cells:
        cell_x = [cell[0] * 5.0 - 2.5 for cell in cells] + [
            cell[0] * 5.0 + 2.5 for cell in cells
        ]
        cell_z = [cell[2] * 5.0 - 2.5 for cell in cells] + [
            cell[2] * 5.0 + 2.5 for cell in cells
        ]
        if (
            max(point[0] for point in points) < min(cell_x) - 2.5
            or min(point[0] for point in points) > max(cell_x) + 2.5
            or max(point[1] for point in points) < min(cell_z) - 2.5
            or min(point[1] for point in points) > max(cell_z) + 2.5
        ):
            raise ValueError(
                f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                f"{label} footprint does not overlap occupied cells"
            )
    return polygon_count, hole_count, len(ports)


def validate_floorplans(pieces):
    """Fail Builder Catalogue import rather than publish bad shapes.

    Default, owner-variant, merged-partition and connection-collar
    records are all validated. Every imported mesh variant must have
    a floorplan variant with the same key; there is no silent room
    fallback. Zero-geometry pieces (Sign in the current catalogue)
    are counted and left without an invented footprint.
    """
    counts = {
        "structural_pieces": 0,
        "exterior_pieces": 0,
        "interior_pieces": 0,
        "footprints": 0,
        "interior_footprints": 0,
        "variant_footprints": 0,
        "partition_footprints": 0,
        "connection_footprints": 0,
        "zero_geometry_pieces": 0,
        "polygons": 0,
        "holes": 0,
        "ports": 0,
    }
    seen_techs = set()
    for piece in pieces:
        name = piece.get("name") or piece.get("tech") or "unknown piece"
        tech = piece.get("tech") or name
        if tech in seen_techs:
            raise ValueError(
                f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                "duplicate tech"
            )
        seen_techs.add(tech)
        piece_class = floorplan_class(
            piece.get("builder_group"),
            piece.get("kind"),
            tech,
            piece.get("face_type") or "",
        )
        counts[f"{piece_class}_pieces"] += 1
        bounds = piece.get("bounds") or []
        has_geometry = len(bounds) == 6 and any(abs(float(v)) > 1e-9 for v in bounds)
        floorplan = piece.get("floorplan") or {}
        polygons = floorplan.get("polygons") or []
        if has_geometry and not polygons:
            raise ValueError(
                f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                "assembled geometry produced no footprint"
            )
        polygon_count, hole_count, port_count = _validate_floorplan_record(
            floorplan,
            name,
            tech,
            "default",
            bounds=bounds,
            cells=piece.get("grid_cells") or [],
        )
        counts["polygons"] += polygon_count
        counts["holes"] += hole_count
        counts["ports"] += port_count
        if polygons:
            counts["footprints"] += 1
            if piece_class == "interior":
                counts["interior_footprints"] += 1
        elif not has_geometry:
            counts["zero_geometry_pieces"] += 1

        mesh_variants = piece.get("mesh_variants") or {}
        floorplan_variants = piece.get("floorplan_variants") or {}
        if set(mesh_variants) != set(floorplan_variants):
            raise ValueError(
                f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                "mesh/floorplan variant keys differ "
                f"({sorted(mesh_variants)} != {sorted(floorplan_variants)})"
            )
        for owner in sorted(floorplan_variants):
            record = floorplan_variants[owner]
            if not (record.get("polygons") or []):
                raise ValueError(
                    f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                    f"{owner} variant produced no footprint"
                )
            polygon_count, hole_count, port_count = _validate_floorplan_record(
                record, name, tech, f"{owner} variant"
            )
            counts["variant_footprints"] += 1
            counts["polygons"] += polygon_count
            counts["holes"] += hole_count
            counts["ports"] += port_count

        partition_meshes = piece.get("partition_meshes") or {}
        partition_floorplans = piece.get("partition_floorplans") or {}
        if set(partition_meshes) != set(partition_floorplans):
            raise ValueError(
                f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                "partition mesh/floorplan keys differ"
            )
        for key in sorted(partition_floorplans):
            record = partition_floorplans[key]
            if not (record.get("polygons") or []):
                raise ValueError(
                    f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                    f"{key} partition produced no footprint"
                )
            polygon_count, hole_count, _ = _validate_floorplan_record(
                record, name, tech, f"{key} partition"
            )
            counts["partition_footprints"] += 1
            counts["polygons"] += polygon_count
            counts["holes"] += hole_count

        connection_records = []
        if piece.get("opening_connection_floorplan"):
            connection_records.append(piece["opening_connection_floorplan"])
        for part in piece.get("mesh_parts") or []:
            if part.get("connection_floorplan"):
                connection_records.append(part["connection_floorplan"])
        for record in connection_records:
            if not (record.get("polygons") or []):
                raise ValueError(
                    f"Builder Catalogue floorplan generation failed for {name} ({tech}): "
                    "connection collar produced no footprint"
                )
            polygon_count, hole_count, _ = _validate_floorplan_record(
                record, name, tech, "connection collar"
            )
            counts["connection_footprints"] += 1
            counts["polygons"] += polygon_count
            counts["holes"] += hole_count
    return counts

def planner_surface(doc):
    """Flood/fog volumes have shaders, not visible building surfaces."""
    name = doc.get("m_Name", "").casefold()
    shader = doc.get("m_Shader", {}).get("Name", "").casefold()
    return not (
        name.startswith(
            (
                "x_basewaterfog",
                "x_waterplane",
                "waterplane",
                "waterspray",
                "underflood",
                "waterrunonwall",
                "x_cyclopsleak",
                "x_baseleak",
                "x_techlight_cone",
                "x_spotlight",
                "flare_",
            )
        )
        or any(
            v in shader
            for v in ("fogvolume", "waterplane", "waterclip", "glassexteriorwaterfix")
        )
    )


def generator_roots(folder, name, source):
    """Prefab roots have no parent; same-name nested display models are not roots."""
    candidates = [
        (ident, src, path)
        for ident, label, kind, src, path in index(folder)
        if kind == "GameObject"
        and src == source
        and label.casefold() == name.casefold()
    ]
    roots = []
    for ident, src, path in candidates:
        if path:
            document = json_file(path)
            parent = document.get("m_Transform", {}).get("m_Father")
            if parent is not None and parent.get("m_PathID") == 0:
                roots.append((ident, src))
    if len(roots) == 1:
        return roots
    if len(roots) > 1 or len(candidates) > 1:
        raise ValueError("Ambiguous generator prefab root: " + name)
    return [(ident, src) for ident, src, _ in candidates]


def underwater_models(folder, source, hide_supports=False):
    """Use BaseSurfaceModel's actual serialized wet/dry references."""
    overrides = {}
    for ident, name, kind, src, path in index(folder):
        if src == source and hide_supports and kind == "GameObject":
            lower = name.casefold()
            if lower in (
                "leg",
                "foot",
                "pillar",
                "pillars",
                "adjustablesupport",
            ) or lower.startswith(("basefoundationpillar", "baseroommoonpoolsupport")):
                overrides[str(ident)] = False
        if src != source or name != "BaseSurfaceModel" or not path:
            continue
        text = text_file(path)
        for field, active in [("aboveWaterModel", False), ("underWaterModel", True)]:
            m = re.search(
                r"PPtr<GameObject> "
                + field
                + r"\s+int m_FileID = 0\s+SInt64 m_PathID = (-?\d+)",
                text,
            )
            if m:
                overrides[m[1]] = active
    return overrides


def bounds_from_document(doc):
    """Only explicit ConstructableBounds count as collision bounds, not render extents."""
    points = []
    for text in doc.get("documents", {}).get("ConstructableBounds", []):
        values = {}
        for name in ["position", "extents"]:
            m = re.search(
                r"Vector3 "
                + name
                + r"\s+float x = ([^\n]+)\s+float y = ([^\n]+)\s+float z = ([^\n]+)",
                text,
            )
            if m:
                values[name] = [float(m[i]) for i in range(1, 4)]
        if len(values) == 2:
            p, e = values["position"], values["extents"]
            points.append(
                [p[i] - e[i] for i in range(3)] + [p[i] + e[i] for i in range(3)]
            )
    return points


def classify(tech, group, doc):
    scalars = doc.get("scalars", {})
    kind = (
        "interior"
        if group in ("InteriorPieces", "InteriorModules", "Miscellaneous")
        else "exterior"
    )
    occupancy = "free" if kind == "interior" else ""
    if any(k in scalars for k in ["BaseAddCellGhost", "BaseAddCorridorGhost"]):
        kind = "base_cell"
        occupancy = ""
    if "BaseAddFaceGhost" in scalars:
        kind = "face"
        occupancy = "wall"
    if "BaseAddModuleGhost" in scalars:
        kind = "module"
        face = scalars["BaseAddModuleGhost"].get("faceType")
        occupancy = {
            10: "console",
            11: "wall",
            12: "wall",
            13: "center",
            14: "center",
            15: "center",
            16: "wall",
            17: "wall",
        }.get(face, "wall")
    if "BaseAddBulkheadGhost" in scalars:
        kind = "face"
        occupancy = "bulkhead"
    if "BaseAddLadderGhost" in scalars:
        kind = "face"
        occupancy = "ladder"
    if "BaseAddWaterPark" in "".join(scalars):
        kind = "module"
        occupancy = "center"
    return kind, occupancy


BASE_PLANNER_PARTS = ("builder-catalogue", "placement-rules", "builder-models")
# Catalogue-owned piece fields. Everything else on a piece
# (integrity/power, collision bounds, physics queries,
# partition offsets) is placement-rules owned, joined by tech.
# Mesh/icon references stay in the catalogue; the files they
# name are builder-models owned.
_CATALOGUE_PIECE_FIELDS = (
    "opening_cover_mesh", "opening_connection_mesh",
    "opening_connection_floorplan", "wall_replacement",
    "id", "tech", "name", "builder_group", "category", "order",
    "recipe_id", "icon", "mesh", "body_mesh", "mesh_parts",
    "mesh_variants", "floorplan_variants", "partition_meshes",
    "partition_floorplans", "bounds", "grid_cells",
    "connectors", "walls", "wall_slots", "center_slots", "cell_type",
    "kind", "occupancy", "glass", "face_type", "allowed_on",
    "constructable", "model_status", "floorplan",
)


def split_document(result, only):
    """Partition the combined base-planner document by owner.

    Catalogue + placement pieces merge back to the combined
    pieces by tech; builder-models writes no document at all
    (only the base-planner-models directory), so it returns the
    combined result for counts only.
    """
    if only == "builder-catalogue":
        return {
            "schema_version": result.get("schema_version", 1),
            "floorplan_version": result.get("floorplan_version", FLOORPLAN_VERSION),
            "game_id": result.get("game_id"),
            "cell_size": result.get("cell_size"),
            "pieces": [
                {k: piece[k] for k in _CATALOGUE_PIECE_FIELDS if k in piece}
                for piece in result.get("pieces", [])
            ],
            "recipes": result.get("recipes", []),
            "source_assembly_sha256": result.get("source_assembly_sha256"),
            "geometry_note": result.get("geometry_note"),
        }
    if only == "placement-rules":
        return {
            "schema_version": result.get("schema_version", 1),
            "game_id": result.get("game_id"),
            "cell_size": result.get("cell_size"),
            "pieces": [
                {
                    "tech": piece.get("tech"),
                    **{
                        k: v
                        for k, v in piece.items()
                        if k not in _CATALOGUE_PIECE_FIELDS
                    },
                }
                for piece in result.get("pieces", [])
            ],
            "rules": result.get("rules", {}),
            "source_assembly_sha256": result.get("source_assembly_sha256"),
        }
    return result


def _extract(args):
    game = args.game
    work = args.work
    output = args.output
    only = getattr(args, "only", None)
    if only not in (None, *BASE_PLANNER_PARTS):
        raise ValueError("Unknown base-planner split: " + str(only))
    # Split modes always assemble geometry: catalogue bounds/mesh
    # references and placement physics are derived from it, so
    # --catalog-only (degraded bounds/meshes) is combined-only.
    catalog_only = bool(getattr(args, "catalog_only", False)) and only is None
    # Catalogue/rules assembly writes model files only into work,
    # never into the published output; combined/models publish
    # base-planner-models under output as before.
    model_output = (
        output if only in (None, "builder-models") else work / "split-model-output"
    )
    ensure_dir(work, parents=True, exist_ok=True)
    ensure_dir(output, parents=True, exist_ok=True)
    evidence = work / "evidence"
    ensure_dir(evidence, exist_ok=True)
    view_store = _ViewStore(work)

    def run(command):
        with (work / "import.log").open("a", encoding="utf-8") as log:
            run_child(
                normalize_command([str(v) for v in command]),
                check=True, retry_transient=True, logger=lambda m: print(m, flush=True),
                env=normalize_env(dict(os.environ, DOTNET_ROLL_FORWARD="Major")),
                stdout=log,
                stderr=subprocess.STDOUT,
            )

    profile = profile_for_game_root(game)
    below_zero = profile.pointer_reference
    extra_types = list(profile.base_planner_extra_types)
    decompile_types = [
        "uGUI_BuilderMenu",
        "KnownTech",
        "BaseSpotLight",
        "TechLight",
        "GhostCrafter",
        "CoffeeVendingMachine",
        "VendingMachine",
        "MedicalCabinet",
        "Radio",
        "Base",
        "CraftData",
        "BaseHullStrength",
        "SolarPanel",
        "ThermalPlant",
        "BaseBioReactor",
        "BaseNuclearReactor",
        "FiltrationMachine",
        "Charger",
        "Vehicle",
        "MapRoomFunctionality",
    ] + extra_types
    source_hash = hashlib.sha256(
        (game / "Managed/Assembly-CSharp.dll").read_bytes()
    ).hexdigest()

    def evidence_task():
        # One SchemaProbe process decompiles every type.  Evidence lives
        # in shared work, so a marker keyed by assembly + probe build
        # lets reimports skip both spawns entirely.
        marker = evidence / ".complete.json"
        try:
            probe_stat = Path(args.schema_probe).stat()
            probe_key = [probe_stat.st_size, probe_stat.st_mtime_ns]
        except OSError:
            probe_key = None
        wanted = {
            "assembly_sha256": source_hash,
            "probe": probe_key,
            "types": decompile_types,
        }
        required = (
            "TechType.cs",
            "CraftData.cs",
            "Base.cs",
            "object-component-hierarchy.json",
        )
        if (
            marker.is_file()
            and all((evidence / name).is_file() for name in required)
            and json.loads(marker.read_text(encoding="utf-8-sig")) == wanted
        ):
            return
        run(
            [
                args.dotnet,
                args.schema_probe,
                "--decompile-types",
                game / "Managed/Assembly-CSharp.dll",
                ",".join(decompile_types),
                evidence,
            ]
        )
        run(
            [
                args.dotnet,
                args.schema_probe,
                game / "Managed/Assembly-CSharp.dll",
                evidence,
            ]
        )
        marker.write_text(json.dumps(wanted) + "\n", encoding="utf-8")

    pda = work / "pda"

    def pda_task():
        if (
            (below_zero and not (pda / "selected-pda.json").is_file())
            or not (pda / "PDAData.txt").is_file()
            or "defaultTech"
            not in (pda / "PDAData.txt").read_text(encoding="utf-8-sig")
        ):
            if below_zero:
                from below_zero_reference import stage_main

                bundle = stage_main(game, work / "pda-bundles")
            else:
                bundle = next(bundle_dir(game).glob("main.unity_*.bundle"))
            run(
                [
                    args.dotnet,
                    args.assetstudio,
                    bundle,
                    "-m",
                    "dump",
                    "-t",
                    "monoBehaviour",
                    "--filter-by-name",
                    "Player,GameData,PDAData" if below_zero else "PDAData",
                    "--assembly-folder",
                    game / "Managed",
                    "-g",
                    "none",
                    "-o",
                    pda,
                    "-r",
                ]
                + (
                    ["--export-asset-list", "xml", "-f", "assetName_pathID"]
                    if below_zero
                    else []
                )
            )
        if below_zero:
            from below_zero_reference import select_current_pda

            select_current_pda(pda)

    resources = work / "resources"
    ensure_dir(resources, exist_ok=True)

    def asset(mode, kind, names, destination):
        run(
            [
                args.dotnet,
                args.assetstudio,
                game / "resources.assets",
                "-m",
                mode,
                "-t",
                kind,
                "--filter-by-name",
                names,
                "--assembly-folder",
                game / "Managed",
                "-g",
                "none",
                "-o",
                destination,
                "-r",
            ]
        )

    def tech_data_task():
        if not (resources / "TechData.txt").is_file():
            destination = resources / "tech-export"
            asset("export", "textAsset", "TechData", destination)
            shutil.copy2(
                destination / "TechData.txt", resources / "TechData.txt"
            )

    def ent_tech_task():
        if not (resources / "EntTechData.txt").is_file() or "prefabName" not in (
            resources / "EntTechData.txt"
        ).read_text(encoding="utf-8-sig"):
            destination = resources / "ent-export"
            asset("dump", "monoBehaviour", "EntTechData", destination)
            shutil.copy2(
                destination / "EntTechData.txt", resources / "EntTechData.txt"
            )

    # Evidence, PDA and resource exports are independent game reads;
    # run them concurrently instead of five serial dotnet spawns.
    _parallel_map(
        lambda task: task(),
        [evidence_task, pda_task, tech_data_task, ent_tech_task],
        4,
    )
    enum = evidence / "TechType.cs"
    craft = (evidence / "CraftData.cs").read_text(encoding="utf-8-sig")
    base = (evidence / "Base.cs").read_text(encoding="utf-8-sig")
    order = catalog_order(craft)
    # The menu displays KnownTech Available/Locked entries, not every legacy
    # entry still listed in CraftData. Retain every normal unlock route (without
    # applying any particular player's progress), excluding unreachable leftovers.
    from extract_encyclopedia_details import acquisition_routes

    numeric_names = {
        int(n): name
        for name, n in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)", enum.read_text(encoding="utf-8-sig"), re.M
        )
    }
    unlocks = acquisition_routes(
        (pda / "PDAData.txt").read_text(encoding="utf-8-sig"), numeric_names
    )
    language = game / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json"
    lang = jsonc(language)
    recipes = recipes_from_game(
        resources / "TechData.txt", enum, evidence / "CraftData.cs", language
    )
    by_tech = {i["tech_type"]: i for i in recipes}
    dimensions = cell_dimensions(base)
    size = [
        number(v)
        for v in re.search(r"cellSize = new Vector3\(([^)]*)\)", base)[1].split(",")
    ]
    room_faces = face_records(base, "roomFaces", size)
    moon_faces = face_records(base, "moonpoolFaces", size)
    large_faces = face_records(base, "largeRoomFaces", size)
    generators = dict(re.findall(r'new PieceData\(Piece\.(\w+), "([^"]+)"', base))
    # Relationships are Base.Build*Geometry's main Piece choices. Names resolve
    # through this installation's actual LoadPieces table before opening bundles.
    main_piece = {
        "BasePlanter": "RoomPlanterSide",
        "BaseRoom": "Room",
        "BaseFoundation": "Foundation",
        "BaseMoonpool": "Moonpool",
        "BaseLargeRoom": "LargeRoom",
        "BaseMapRoom": "MapRoom",
        "BaseObservatory": "Observatory",
        "BaseConnector": "ConnectorTube",
        "BaseCorridorI": "CorridorIShape",
        "BaseCorridorL": "CorridorLShape",
        "BaseCorridorT": "CorridorTShape",
        "BaseCorridorX": "CorridorXShape",
        "BaseCorridorGlassI": "CorridorIShapeGlass",
        "BaseCorridorGlassL": "CorridorLShapeGlass",
        "BaseHatch": "RoomHatch",
        "BaseWindow": "RoomWindowSide",
        "BaseReinforcement": "RoomReinforcementSide",
        "BaseFiltrationMachine": "RoomFiltrationMachine",
        "BaseBioReactor": "RoomBioReactor",
        "BaseNuclearReactor": "RoomNuclearReactor",
        "BaseGlassDome": "RoomExteriorTopGlass",
        "BaseLargeGlassDome": "LargeRoomExteriorTopGlass",
        "BaseBulkhead": "CorridorBulkhead",
        "BasePartition": "PartitionCentralI",
        "BasePartitionDoor": "PartitionDoor",
        "BaseUpgradeConsole": "MoonpoolUpgradeConsole",
        "BaseControlRoom": "ControlRoom",
        "BaseRechargePlatform": "RechargePlatform",
        "BaseMoonpoolExpansion": "MoonpoolExpansion",
    }
    cells = {
        "BaseRoom": "Room",
        "BaseFoundation": "Foundation",
        "BaseMoonpool": "Moonpool",
        "BaseLargeRoom": "LargeRoom",
        "BaseMapRoom": "MapRoom",
        "BaseObservatory": "Observatory",
        "BaseConnector": "Connector",
        "BaseControlRoom": "ControlRoom",
        "BaseRechargePlatform": "RechargePlatform",
        "BaseMoonpoolExpansion": "MoonpoolExpansionE",
    }
    for t in main_piece:
        if "Corridor" in t:
            cells[t] = "Corridor"
    variant_templates = {
        "BaseFiltrationMachine": {
            "Room": "RoomFiltrationMachine",
            "LargeRoom": "LargeRoomFiltrationMachine",
            "LargeRoomShort": "LargeRoomFiltrationMachineShort",
        },
        "BasePlanter": {
            "ControlRoom": "ControlRoomPlanterSide",
            "Room": "RoomPlanterSide",
            "Moonpool": "MoonpoolPlanterSide",
            "MoonpoolShort": "MoonpoolPlanterSideShort",
            "LargeRoom": "LargeRoomPlanterSide",
            "LargeRoomShort": "LargeRoomPlanterSideShort",
            "CorridorSide": "CorridorIShapePlanterSide",
            "MapRoom": "MapRoomPlanterSide",
            "MoonpoolExpansionE": "MoonpoolExpansionPlanterSide",
        },
        "BaseUpgradeConsole": {
            "Moonpool": "MoonpoolUpgradeConsole",
            "MoonpoolShort": "MoonpoolUpgradeConsoleShort",
        },
        "BaseHatch": {
            "ControlRoom": "ControlRoomHatch",
            "Room": "RoomHatch",
            "Corridor": "CorridorHatch",
            "CorridorSide": "CorridorIShapeHatchSide",
            "CorridorTop": "CorridorIShapeHatchTop",
            "CorridorBottom": "CorridorIShapeHatchBottom",
            "CorridorTTop": "CorridorTShapeHatchTop",
            "CorridorTBottom": "CorridorTShapeHatchBottom",
            "CorridorXTop": "CorridorXShapeHatchTop",
            "CorridorXBottom": "CorridorXShapeHatchBottom",
            "Moonpool": "MoonpoolHatch",
            "MoonpoolShort": "MoonpoolHatchShort",
            "LargeRoom": "LargeRoomHatch",
            "LargeRoomShort": "LargeRoomHatchShort",
            "Observatory": "ObservatoryHatch",
            "MapRoom": "MapRoomHatch",
            "MoonpoolExpansionE": "MoonpoolExpansionHatch",
        },
        "BaseWindow": {
            "ControlRoom": "ControlRoomWindowSide",
            "Room": "RoomWindowSide",
            "Corridor": "CorridorWindow",
            "CorridorSide": "CorridorIShapeWindowSide",
            "CorridorTop": "CorridorIShapeWindowTop",
            "CorridorTTop": "CorridorTShapeWindowTop",
            "CorridorXTop": "CorridorXShapeWindowTop",
            "Moonpool": "MoonpoolWindowSide",
            "MoonpoolShort": "MoonpoolWindowSideShort",
            "LargeRoom": "LargeRoomWindowSide",
            "LargeRoomShort": "LargeRoomWindowSideShort",
            "MapRoom": "MapRoomWindowSide",
            "MoonpoolExpansionE": "MoonpoolExpansionWindowSide",
        },
        "BaseReinforcement": {
            "ControlRoom": "ControlRoomReinforcementSide",
            "Room": "RoomReinforcementSide",
            "Moonpool": "MoonpoolReinforcementSide",
            "MoonpoolShort": "MoonpoolReinforcementSideShort",
            "LargeRoom": "LargeRoomReinforcementSide",
            "LargeRoomShort": "LargeRoomReinforcementSideShort",
            "CorridorSide": "CorridorIShapeReinforcementSide",
            "MapRoom": "MapRoomReinforcementSide",
            "MoonpoolExpansionE": "MoonpoolExpansionReinforcementSide",
        },
    }
    templates = (
        {key for variants in variant_templates.values() for key in variants.values()}
        | set(main_piece.values())
        | {
            "RoomCoverSide",
            "RoomCoverSideVariant",
            "RoomExteriorTop",
            "RoomExteriorBottom",
            "RoomInteriorTop",
            "RoomInteriorTopGlass",
            "RoomInteriorTopHole",
            "RoomInteriorBottom",
            "RoomInteriorBottomHole",
            "RoomCorridorConnector",
            "MoonpoolCorridorConnector",
            "MoonpoolCorridorConnectorShort",
            "LargeRoomCorridorConnector",
            "LargeRoomCorridorConnectorShort",
            "ObservatoryCoverSide",
            "ObservatoryCorridorConnector",
            "MapRoomCorridorConnector",
            "CorridorCap",
            "CorridorHatch",
            "ObservatoryHatch",
            "MoonpoolHatch",
            "MoonpoolHatchShort",
            "LargeRoomHatch",
            "LargeRoomHatchShort",
            "MapRoomHatch",
            "MapRoomCoverSide",
            "MoonpoolCoverSide",
            "MoonpoolCoverSideShort",
            "LargeRoomCoverSide",
            "LargeRoomCoverSideShort",
            "LargeRoomExteriorTop",
            "LargeRoomExteriorBottom",
            "LargeRoomInteriorTop",
            "LargeRoomInteriorTopGlass",
            "LargeRoomInteriorTopHole1",
            "LargeRoomInteriorTopHole2",
            "LargeRoomInteriorTopHole3",
            "LargeRoomInteriorTopHole4",
            "LargeRoomInteriorBottom",
            "LargeRoomInteriorBottomHole1",
            "LargeRoomInteriorBottomHole2",
            "LargeRoomInteriorBottomHole3",
            "LargeRoomInteriorBottomHole4",
        }
    )
    templates |= {
        "RoomAdjustableSupport",
        "LargeRoomAdjustableSupport",
        "RoomExteriorFoundationBottom",
        "LargeRoomExteriorFoundationBottom",
    }
    templates |= {key for key in generators if key.startswith("Partition")} | {
        "RoomCoverTop",
        "RoomCoverBottom",
        "LargeRoomCoverTop",
        "LargeRoomCoverBottom",
        "RoomWaterParkTop",
        "RoomWaterParkBottom",
        "RoomWaterParkSide",
        "RoomWaterParkCeilingTop",
        "RoomWaterParkCeilingGlass",
        "RoomWaterParkCeilingGlassDome",
        "RoomWaterParkCeilingMiddle",
        "RoomWaterParkFloorBottom",
        "RoomWaterParkFloorMiddle",
        "LargeRoomWaterParkWalls",
        "LargeRoomWaterParkCeilingTop",
        "LargeRoomWaterParkCeilingGlass",
        "LargeRoomWaterParkCeilingGlassDome",
        "LargeRoomWaterParkCeilingMiddle",
        "LargeRoomWaterParkCeilingMiddleTop",
        "LargeRoomWaterParkCeilingTopMiddle",
        "LargeRoomWaterParkCeilingMiddleMiddle",
        "LargeRoomWaterParkFloorBottom",
        "LargeRoomWaterParkFloorMiddle",
        "LargeRoomWaterParkFloorMiddleBottom",
        "LargeRoomWaterParkFloorBottomMiddle",
        "LargeRoomWaterParkFloorMiddleMiddle",
        # Built ladder halves; without these the ladder falls back to
        # its untextured Habitat Builder ghost model.
        "RoomLadderTop",
        "RoomLadderBottom",
        "LargeRoomLadderTop",
        "LargeRoomLadderBottom",
        "CorridorIShapeLadderTop",
        "CorridorIShapeLadderBottom",
    }
    corridor_defs = corridor_definitions(base)
    templates |= {
        face["piece"]
        for definition in corridor_defs.values()
        for face in definition["faces"]
        if face["face"] in ("Solid", "Hole")
    }
    templates |= {
        definition[key]
        for definition in corridor_defs.values()
        for key in ("support", "adjustable_support")
        if definition[key] != "Invalid"
    }
    templates |= {
        key.replace("ExtClosed", "IntClosed").replace("ExtOpened", "IntOpened")
        for key in list(templates)
        if "ExtClosed" in key or "ExtOpened" in key
    }
    templates |= {
        key
        for key in generators
        if key.startswith(("ControlRoom", "MoonpoolExpansion"))
    }
    model_paths = {}
    generator_physics = {}
    prefab_physics = {}
    built_components = {}
    workers = _worker_count(scheduled=getattr(args, 'wait_file', None) is not None)
    numeric_by_name = {name: n for n, name in numeric_names.items()}
    main_piece_values = set(main_piece.values())
    catalog = load_catalog(game)
    deps = dependency_index(catalog)
    # Runtime reactor storage lives on module prefabs, not their visible
    # generator geometry or their Habitat Builder ghosts.
    module_paths = {
        tech: "Submarine/Build/" + tech + "Module.prefab"
        for tech in ("BaseBioReactor", "BaseNuclearReactor")
    }
    module_names = {
        tech: prefab_dependencies(catalog, path, deps)
        for tech, path in module_paths.items()
    }
    paths = {}
    names = {}
    constructors = {}
    construction_names = {}
    hierarchy = {}
    physics = transform_physics = merge_physics = None
    cache = None
    if not catalog_only:
        paths = {
            key: "Base/GeneratorPieces/" + generators[key] + ".prefab"
            for key in templates
            if key in generators
        }
        names = {
            key: prefab_dependencies(catalog, path, deps) for key, path in paths.items()
        }
        from base_planner_physics import (
            physics,
            transform_physics,
            merge_physics,
            COLLIDER_TYPES,
        )

        hierarchy = json.loads(
            (evidence / "object-component-hierarchy.json").read_text(
                encoding="utf-8-sig"
            )
        )
        mapping = prefab_map(
            resources / "EntTechData.txt",
            enum,
            database(game / "StreamingAssets/SNUnmanagedData/prefabs.db"),
        )
        # Prepare bundles for the whole authored catalog: the unlock
        # filter (and Below Zero story grants) is a published-input
        # join below, and a superset universe keeps batch grouping
        # stable whether or not this run waits.
        constructors = {
            tech: records
            for tech, records in mapping.items()
            if tech in {t for t, _, _ in order} | {"Battery", "PowerCell"}
        }
        construction_names = {
            record["prefab"]: prefab_dependencies(catalog, record["prefab"], deps)
            for records in constructors.values()
            for record in records
        }
        shared = shared_model_cache(getattr(args, "model_cache", None))
        cache = BundleCache(
            shared / "bundles" if shared else work / "bundle-cache",
            bundle_dir(game),
            args.assetstudio,
            args.dotnet,
            game / "Managed",
            args.schema_probe,
            extra_dump_types=COLLIDER_TYPES,
            canonical=shared is not None,
        )
        # Reactor module bundles join the main cache instead of a second
        # cache root re-exporting overlapping bundles with its own
        # info/dump/mesh/SchemaProbe processes per batch.
        _prepare_bundles(
            cache,
            [
                name
                for values in [
                    *names.values(),
                    *construction_names.values(),
                    # Reactor module components feed placement
                    # power rules only; models mode skips them.
                    *([] if only == "builder-models" else module_names.values()),
                ]
                for name in values
            ],
            workers,
        )
        module_cache = cache
    else:
        shared = shared_model_cache(getattr(args, "model_cache", None))
        module_cache = BundleCache(
            shared / "bundles" if shared else work / "power-module-cache",
            bundle_dir(game),
            args.assetstudio,
            args.dotnet,
            game / "Managed",
            args.schema_probe,
            canonical=shared is not None,
        )
        _prepare_bundles(
            module_cache,
            [name for values in module_names.values() for name in values],
            workers,
        )

    # Generator models, builder prefabs and reactor modules are
    # independent once bundles are prepared; run them on one pool and
    # apply results in the original order below.
    def generator_job(key, path):
        folder = work / "views" / key
        links, primary = view_store.materialise(cache, names[key], folder, path)
        roots = generator_roots(folder, generators[key], primary)
        target = work / "generator-models" / (key + ".bin")
        reactor = components = None
        if key in ("RoomBioReactor", "RoomNuclearReactor"):
            components = {}
            for _, name, kind, src, dump in index(folder):
                if (
                    kind == "MonoBehaviour"
                    and src == primary
                    and dump
                    and name
                    in ("PowerSource", "BaseBioReactor", "BaseNuclearReactor", "StorageContainer")
                ):
                    text = text_file(dump)
                    components[name] = {
                        m[1]: scalar(text, m[1])
                        for m in re.finditer(r"^\t(?:\w+) (\w+) = ", text, re.M)
                    }
            reactor = (
                "BaseBioReactor" if key == "RoomBioReactor" else "BaseNuclearReactor"
            )
        available = False
        model_physics = None
        if roots:
            appearance = {}
            result = build_model(
                folder,
                folder,
                generators[key],
                -1,
                target,
                links,
                appearance=appearance,
                root_override=roots[0],
                surface_filter=planner_surface,
                active_overrides=underwater_models(
                    folder,
                    primary,
                    hide_supports=key in main_piece_values
                    and key
                    not in (
                        "RoomHatch",
                        "RoomWindowSide",
                        "RoomReinforcementSide",
                        "RoomFiltrationMachine",
                        "RoomBioReactor",
                        "RoomNuclearReactor",
                        "RoomPlanterSide",
                        "MoonpoolUpgradeConsole",
                    ),
                ),
                posed_vertices=prepare_skin(args, folder, roots[0], links),
            )
            if result:
                available = True
                write_bindings(target, appearance, names[key])
            model_physics = physics(
                folder, root_override=roots[0], links=links, hierarchy=hierarchy
            )
        return available, target, model_physics, reactor, components

    def prefab_job(tech, records):
        numeric = numeric_by_name.get(tech, -1)
        for record in records:
            folder = work / "constructable-views" / tech / record["stem"]
            links, _primary = view_store.materialise(
                cache,
                construction_names[record["prefab"]],
                folder,
                record["prefab"],
            )
            root = construction_root(folder, tech, numeric, hierarchy)
            if root[0] is None:
                continue
            sections, scalars, documents = read_components(
                folder, tech, numeric, links
            )
            previous = prefabs.get(tech, {})
            doc = dict(
                previous, sections=sections, scalars=scalars, documents=documents
            )
            # Rebuild from cached source so old preview meshes cannot retain
            # flood volumes or lose the new per-index material bindings.
            target = work / "prefab-models" / (tech + ".bin")
            appearance = {}
            if build_model(
                folder,
                folder,
                tech,
                numeric,
                target,
                links,
                appearance=appearance,
                root_override=root,
                surface_filter=planner_surface,
                active_overrides=underwater_models(folder, root[1]),
                posed_vertices=prepare_skin(args, folder, root, links),
            ):
                doc["model_file"] = str(target)
                write_bindings(
                    target, appearance, construction_names[record["prefab"]]
                )
            return doc, physics(
                folder, root_override=root, links=links, hierarchy=hierarchy
            )
        return None, None

    def module_job(tech, path):
        folder = work / "power-module-views" / tech
        _links, primary = view_store.materialise(
            module_cache, module_names[tech], folder, path
        )
        if primary is None:
            raise FileNotFoundError(folder / "primary-source")
        components = {}
        for _, name, kind, src, dump in index(folder):
            if (
                kind == "MonoBehaviour"
                and src == primary
                and dump
                and name in ("PowerSource", "StorageContainer")
            ):
                text = text_file(dump)
                components[name] = {
                    m[1]: scalar(text, m[1])
                    for m in re.finditer(r"^\t(?:\w+) (\w+) = ", text, re.M)
                }
        return components

    early_jobs = [("model", key, path) for key, path in paths.items()] + (
        []
        if only == "builder-models"
        else [("module", tech, path) for tech, path in module_paths.items()]
    )
    prefabs = {}
    job_counts = {"model": 0, "prefab": 0}

    def run_job(job):
        kind, key, payload = job
        if kind == "model":
            return generator_job(key, payload)
        if kind == "prefab":
            return prefab_job(key, payload)
        return module_job(key, payload)

    def job_progress(_completed, job, result, error):
        kind, key, _payload = job
        if kind == "module" or error is not None:
            return
        job_counts[kind] += 1
        if kind == "model":
            event = dict(
                event="base-planner-model",
                piece=key,
                available=result[0],
                completed=job_counts[kind],
                total=len(paths),
            )
        else:
            event = dict(
                event="base-planner-prefab",
                tech=key,
                completed=job_counts[kind],
                total=len(constructors),
            )
        print(json.dumps(event), flush=True)

    def apply_results(jobs, results):
        for (kind, key, _payload), result in zip(jobs, results):
            if kind == "model":
                available, target, model_physics, reactor, components = result
                if reactor is not None:
                    built_components[reactor] = components
                if available:
                    model_paths[key] = target
                if model_physics is not None:
                    generator_physics[str(target)] = model_physics
            elif kind == "prefab":
                doc, model_physics = result
                if doc is not None:
                    prefabs[key] = doc
                    prefab_physics[key] = model_physics
            else:
                built_components[key] = result
    # Generator models and reactor modules read only game files, so
    # they run before the join; prefab statistics, icons and Below
    # Zero story grants are published inputs the scheduler may still
    # be producing alongside the map.
    apply_results(
        early_jobs, _parallel_map(run_job, early_jobs, workers, job_progress)
    )
    wait_file = getattr(args, "wait_file", None)
    if wait_file is not None:
        import time

        # Watchdog: name the wait instead of leaving the last model
        # progress line looking like a stall. The join releases when
        # encyclopedia (which joins on the map), crafting and events
        # have published.
        waited = 0.0
        while not wait_file.is_file():
            if waited == 0.0 or waited % 15.0 < 0.2:
                print(
                    json.dumps(
                        dict(
                            event="base-planner-waiting",
                            message=(
                                "Base models done, waiting for encyclopedia, "
                                f"crafting and events data ({int(waited)}s)"
                            ),
                        )
                    ),
                    flush=True,
                )
            time.sleep(0.2)
            waited += 0.2
    event_path = getattr(args, "events", None)
    if event_path is None and args.data:
        event_path = args.data / "events.json"
    if profile.events_before_planning and event_path and event_path.is_file():
        events = json.loads(event_path.read_text(encoding="utf-8-sig"))
        if profile_from_metadata(events).id != profile.id or events.get("story_version") != 2:
            raise ValueError(
                f"Base Planning needs the selected {profile.label} story dataset"
            )
        for event in events.get("events", []):
            for grant in event.get("blueprint_unlocks", []):
                # Mode 0 (Locked) only reveals a blueprint as
                # locked in the PDA; only mode 1 (Available) grants
                # it, so only that makes a builder
                # entry obtainable through the story.
                if grant.get("mode") != 1:
                    continue
                unlocks.setdefault(grant["tech"], []).append(
                    dict(
                        method="Story blueprint unlock",
                        description=event.get("id", ""),
                        source=event.get("source", ""),
                    )
                )
    order = [row for row in order if row[0] in unlocks]
    if not order:
        raise ValueError("No normally obtainable Habitat Builder entries were found")
    existing = args.data
    reusable = (
        existing
        and (existing / "manifest.json").is_file()
        and json.loads(
            (existing / "manifest.json").read_text(encoding="utf-8-sig")
        ).get("source_assembly_sha256")
        == source_hash
    )
    prefabs = (
        json.loads(
            (existing / "encyclopedia-prefab-data.json").read_text(encoding="utf-8-sig")
        )["by_tech"]
        if reusable and (existing / "encyclopedia-prefab-data.json").is_file()
        else {}
    )
    wanted = {t for t, _, _ in order}
    # Import independently-owned icons: no dependency on the crafting tab's media.
    icon_index = {}
    if reusable and (existing / "crafting-icons.json").is_file():
        icon_index = json.loads(
            (existing / "crafting-icons.json").read_text(encoding="utf-8-sig")
        )
    icons = model_output / "base-planner-models/icons"
    ensure_dir(icons, parents=True, exist_ok=True)
    if not icon_index:
        recipes_file = work / "builder-recipes.json"
        recipes_file.write_text(
            json.dumps([i for i in recipes if i["tech_type"] in wanted]),
            encoding="utf-8",
        )
        config = work / "tools.json"
        config.write_text(
            json.dumps(
                dict(assetstudio=str(args.assetstudio), dotnet=str(args.dotnet))
            ),
            encoding="utf-8",
        )
        run(
            [
                __import__("sys").executable,
                Path(__file__).with_name("extract_crafting_icons.py"),
                "--game",
                game,
                "--tool-config",
                config,
                "--recipes",
                recipes_file,
                "--output",
                work / "icons",
                "--work",
                work / "icon-work",
            ]
        )
        # Recipes are immutable input; icon links live in the
        # icons tool's owned index.
        icon_index = json.loads(
            (work / "icons/crafting-icons.json").read_text(encoding="utf-8-sig")
        )
        icon_root = work / "icons"
    else:
        icon_root = existing
    constructors = {
        tech: records
        for tech, records in constructors.items()
        if tech in wanted | {"Battery", "PowerCell"}
    }
    prefab_jobs = [
        ("prefab", tech, records) for tech, records in constructors.items()
    ]
    apply_results(
        prefab_jobs, _parallel_map(run_job, prefab_jobs, workers, job_progress)
    )
    pieces = []
    cell_physics = {}
    face_types = enumeration(base, "FaceType")

    def assemble(job):
        piece_order, tech, group, category = job
        recipe = by_tech.get(tech)
        if not recipe:
            return None
        cell_entry = None
        doc = prefabs.get(tech, {})
        kind, occupancy = classify(tech, group, doc)
        face_id = next(
            (
                v.get("faceType")
                for k, v in doc.get("scalars", {}).items()
                if k in ("BaseAddFaceGhost", "BaseAddModuleGhost")
            ),
            None,
        )
        face_name = next(
            (
                key
                for key, value in face_types.items()
                if value == face_id
            ),
            "",
        )
        if face_name in ("GlassDome", "LargeGlassDome"):
            occupancy = "ceiling"
            kind = "face"
        elif face_name == "UpgradeConsole":
            occupancy = "console"
            kind = "module"
        elif face_name in ("Partition", "PartitionDoor"):
            occupancy = (
                "partition_door" if face_name == "PartitionDoor" else "partition"
            )
            kind = "module"
        elif face_name in ("WaterPark", "BioReactor", "NuclearReactor"):
            occupancy = "center"
            kind = "module"
        elif face_name == "Ladder":
            occupancy = "ladder"
            kind = "face"
        elif face_name.startswith("Bulkhead"):
            occupancy = "bulkhead"
            kind = "face"
        cell = cells.get(tech, "")
        dims = dimensions.get(cell, [1, 1, 1])
        center = [(dims[i] - 1) * size[i] * 0.5 for i in range(3)]
        if cell:
            kind = "base_cell"
            occupancy = ""
        walls = (
            room_faces
            if cell == "Room"
            else moon_faces
            if cell == "Moonpool"
            else large_faces
            if cell == "LargeRoom"
            else []
        )
        if "Corridor" in tech or cell in ("Connector", "Observatory", "MapRoom"):
            directions = (
                ["North", "South"]
                if tech.endswith(("I", "GlassI"))
                else ["North", "East"]
                if tech.endswith(("L", "GlassL"))
                else ["North", "East", "South"]
                if tech.endswith("T")
                else ["North", "East", "South", "West"]
            )
            if cell == "Corridor" and tech in corridor_defs:
                directions = sorted(
                    [
                        f["direction"]
                        for f in corridor_defs[tech]["faces"]
                        if f["face"] == "Solid" and f["piece"] == "CorridorCap"
                    ],
                    key=["North", "East", "South", "West"].index,
                )
            if cell == "Connector":
                directions = ["Above", "Below"]
            walls = [
                dict(
                    position=[
                        center[i] + NORMALS[d][i] * size[i] * dims[i] * 0.5
                        for i in range(3)
                    ],
                    normal=NORMALS[d],
                    kind="connection",
                )
                for d in directions
            ]
            if cell == "Corridor" and tech in corridor_defs:
                walls = corridor_face_slots(
                    walls,
                    directions,
                    corridor_defs[tech]["faces"],
                    center,
                    size,
                    dims,
                )
        if cell == "MapRoom":
            walls = [
                dict(
                    cell=[0, 0, 1],
                    position=[0, 0, size[2]],
                    normal=NORMALS["West"],
                    kind="connection",
                    rotation=180,
                ),
                dict(
                    cell=[2, 0, 1],
                    position=[2 * size[0], 0, size[2]],
                    normal=NORMALS["East"],
                    kind="connection",
                    rotation=0,
                ),
            ]
        if cell in ("ControlRoom", "MoonpoolExpansionE"):
            walls = cell_face_records(base, cell, size)
        connections = [
            dict(
                w,
                position=[
                    w["position"][i] + w["normal"][i] * size[i] * 0.5 for i in range(3)
                ],
            )
            if w.get("cell") is not None
            else dict(w)
            for w in walls
            if w.get("kind") == "connection"
            and (cell != "Room" or w.get("rotation", 0) % 90 == 0)
        ]
        if tech in ("BaseCorridorI", "BaseCorridorT", "BaseCorridorX"):
            connections += [
                dict(
                    position=[0, sign * size[1] * 0.5, 0],
                    normal=[0, sign, 0],
                    kind="connection",
                )
                for sign in (-1, 1)
            ]
        geometry = []
        main = main_piece.get(tech)
        if main in model_paths:
            geometry.append(
                (
                    model_paths[main],
                    [0, 0, -size[2] * 0.5]
                    if tech == "BaseBulkhead"
                    else [
                        (2 * (dims[i] - 1) - [2, 0, 2][i]) * size[i] * 0.5
                        for i in range(3)
                    ]
                    if cell == "MoonpoolExpansionE"
                    else center,
                    90 if cell == "Connector" else 0,
                )
            )
        elif not catalog_only:
            path = doc.get("model")
            source = (
                Path(doc["model_file"])
                if doc.get("model_file")
                else (existing / path if reusable and path else None)
            )
            if source and source.is_file():
                geometry.append((source, [0, 0, 0], 0))
        corridor_panels = []
        if cell == "Corridor" and tech in corridor_defs:
            definition = corridor_defs[tech]
            for face in definition["faces"]:
                if face["face"] != "Solid" or face["piece"] == "CorridorCap":
                    continue
                keys = [face["piece"]]
                if "ExtClosed" in face["piece"]:
                    keys.append(face["piece"].replace("ExtClosed", "IntClosed"))
                for key in keys:
                    corridor_panels.append(
                        (model_paths.get(key), center, face["yaw"], face["direction"])
                    )
            support = model_paths.get(definition["adjustable_support"])
            if support:
                corridor_panels.append((support, center, 0, "Support"))
        wall_start = None
        if cell == "Corridor":
            # Closed connection caps are per-face replaceable parts.
            wall_start = append_wall_geometry(
                geometry, corridor_cap_parts(walls, model_paths.get("CorridorCap"))
            )
        if cell == "MoonpoolExpansionE":
            wall_start = append_wall_geometry(
                geometry,
                (
                    (
                        model_paths.get("MoonpoolExpansionCap"),
                        w["position"],
                        w["rotation"],
                    )
                    for w in walls
                ),
            )
        if cell == "ControlRoom":
            wall_start = append_wall_geometry(
                geometry,
                (
                    (
                        model_paths.get("ControlRoomCoverSide"),
                        w["position"],
                        w["rotation"],
                    )
                    for w in walls
                ),
            )
            geometry.append((model_paths.get("ControlRoomModuleGeometry"), center, 0))
        if cell == "MapRoom":
            wall_start = append_wall_geometry(
                geometry,
                (
                    (model_paths.get("MapRoomCoverSide"), w["position"], w["rotation"])
                    for w in walls
                ),
            )
        if cell == "Room":
            geometry.extend(
                (model_paths.get(k), center, 0)
                for k in [
                    "RoomExteriorTop",
                    "RoomExteriorBottom",
                    "RoomInteriorTop",
                    "RoomInteriorTopGlass",
                    "RoomInteriorTopHole",
                    "RoomInteriorBottom",
                    "RoomInteriorBottomHole",
                ]
            )
            wall_start = append_wall_geometry(
                geometry,
                (
                    (
                        model_paths.get(
                            "RoomCoverSideVariant" if i % 2 else "RoomCoverSide"
                        ),
                        w["position"],
                        w["rotation"],
                    )
                    for i, w in enumerate(walls)
                ),
            )
        elif cell == "Moonpool":
            wall_start = append_wall_geometry(
                geometry,
                (
                    (
                        model_paths.get(
                            "MoonpoolCoverSideShort"
                            if w["normal"][0]
                            else "MoonpoolCoverSide"
                        ),
                        w["position"],
                        w["rotation"],
                    )
                    for w in walls
                ),
            )
        elif cell == "LargeRoom":
            geometry.extend(
                (model_paths.get(k), center, 0)
                for k in [
                    "LargeRoomExteriorTop",
                    "LargeRoomExteriorBottom",
                    "LargeRoomInteriorTop",
                    "LargeRoomInteriorTopGlass",
                    "LargeRoomInteriorTopHole1",
                    "LargeRoomInteriorTopHole2",
                    "LargeRoomInteriorTopHole3",
                    "LargeRoomInteriorTopHole4",
                    "LargeRoomInteriorBottom",
                    "LargeRoomInteriorBottomHole1",
                    "LargeRoomInteriorBottomHole2",
                    "LargeRoomInteriorBottomHole3",
                    "LargeRoomInteriorBottomHole4",
                ]
            )
            wall_start = append_wall_geometry(
                geometry,
                (
                    (
                        model_paths.get(
                            "LargeRoomCoverSideShort"
                            if w["normal"][0]
                            else "LargeRoomCoverSide"
                        ),
                        w["position"],
                        w["rotation"],
                    )
                    for w in walls
                ),
            )
        if wall_start is None:
            wall_start = len(geometry) - len(walls)
        cover_metadata = {}
        for file, position, yaw, direction in corridor_panels:
            cover_metadata[len(geometry)] = dict(
                role="ceiling_cover"
                if direction == "Above"
                else "floor_cover"
                if direction == "Below"
                else "exterior_support"
                if direction == "Support"
                else "fixed_wall",
                cell=[0, 0, 0],
                wall_slot=next(
                    (
                        i
                        for i, w in enumerate(walls)
                        if w.get("kind") == "wall"
                        and w["normal"] == NORMALS.get(direction)
                    ),
                    None,
                ),
            )
            geometry.append((file, position, yaw))
        if cell in ("Room", "LargeRoom"):
            for face in horizontal_faces(
                base, "roomFaces" if cell == "Room" else "largeRoomFaces", size
            ):
                key = (
                    cell
                    + "Cover"
                    + ("Top" if face["direction"] == "Above" else "Bottom")
                )
                file = model_paths.get(key)
                if file:
                    cover_metadata[len(geometry)] = dict(
                        role="ceiling_cover"
                        if face["direction"] == "Above"
                        else "floor_cover",
                        cell=face["cell"],
                    )
                    geometry.append((file, face["position"], face["rotation"]))
        if tech == "BaseLadder":
            # Default mesh is the built room ladder (both halves), not
            # the white ghost prefab. Parent-specific variants below
            # carry the large-room and corridor halves.
            room_ladder = ladder_mesh_parts(model_paths, size).get("Room")
            if room_ladder:
                geometry = room_ladder
        if tech == "BaseWaterPark":
            geometry = [
                (model_paths[k], [0, 0, 0], 0)
                for k in [
                    "RoomWaterParkTop",
                    "RoomWaterParkBottom",
                    "RoomWaterParkCeilingTop",
                    "RoomWaterParkFloorBottom",
                ]
                if k in model_paths
            ]
            geometry += (
                [
                    (model_paths["RoomWaterParkSide"], [0, 0, 0], yaw)
                    for yaw in (0, 90, 180, 270)
                ]
                if "RoomWaterParkSide" in model_paths
                else []
            )
        if cell and not catalog_only:
            cell_entry = merge_physics(
                [
                    transform_physics(
                        generator_physics.get(str(path), {}), position, yaw
                    )
                    for path, position, yaw in geometry
                    if path
                ]
            )
        relative = "base-planner-models/" + tech + ".bin"
        bounds = (
            combine(
                [
                    part
                    for i, part in enumerate(geometry)
                    if cover_metadata.get(i, {}).get("role") != "exterior_support"
                    and not (
                        part[0]
                        and (
                            "InteriorTopGlass" in part[0].stem
                            or "InteriorTopHole" in part[0].stem
                            or "InteriorBottomHole" in part[0].stem
                        )
                    )
                ],
                model_output / relative,
            )
            if geometry
            else None
        )
        body_mesh = ""
        mesh_parts = []
        if (
            cell
            in (
                "Room",
                "LargeRoom",
                "Moonpool",
                "Corridor",
                "MapRoom",
                "ControlRoom",
                "MoonpoolExpansionE",
            )
            and geometry
        ):
            # Keep a complete fallback mesh, but expose authored replaceable wall,
            # ceiling and floor pieces so fitting windows/doors never leaves a
            # closed white panel behind them in the planner.
            body_mesh = "base-planner-models/" + tech + "-body.bin"
            if not combine(geometry[:1], model_output / body_mesh):
                body_mesh = ""
            for part_index, (file, position, yaw) in enumerate(geometry[1:], 1):
                role = (
                    "wall"
                    if wall_start <= part_index < wall_start + len(walls)
                    else (
                        "roof"
                        if "ExteriorTop" in file.stem
                        else "exterior_floor"
                        if "ExteriorBottom" in file.stem
                        else "interior_roof_glass"
                        if "InteriorTopGlass" in file.stem
                        else interior_hole_role(file.stem)
                        if "InteriorTopHole" in file.stem
                        or "InteriorBottomHole" in file.stem
                        else "interior_roof"
                        if "InteriorTop" in file.stem
                        else "interior_floor"
                        if "InteriorBottom" in file.stem
                        else "floor"
                    )
                    if file
                    else "other"
                )
                part_path = (
                    "base-planner-models/" + tech + "-part-" + str(part_index) + ".bin"
                )
                if file and combine([(file, position, yaw)], model_output / part_path):
                    part = dict(
                        mesh=part_path,
                        role=role,
                        wall_slot=part_index - wall_start if role == "wall" else None,
                    )
                    part.update(cover_metadata.get(part_index, {}))
                    if cell == "Corridor" and role == "wall":
                        # Label the authored CorridorCap explicitly so the
                        # planner can drop it at a connected face without
                        # mistaking it for a room wall panel.
                        part["connection_cap"] = True
                    if cell == "Corridor" and part["role"] in (
                        "ceiling_cover",
                        "floor_cover",
                    ):
                        # The native opened insert retains the surround/frame;
                        # dropping the complete square leaves a visible gap.
                        opened = model_paths.get(file.stem.replace("Closed", "Opened"))
                        if opened:
                            opened_path = (
                                "base-planner-models/"
                                + tech
                                + "-opened-"
                                + str(part_index)
                                + ".bin"
                            )
                            if combine([(opened, position, yaw)], model_output / opened_path):
                                part["opened_mesh"] = opened_path

                    if role == "wall" and cell != "Corridor":
                        key = (
                            cell
                            + "CorridorConnector"
                            + (
                                "Short"
                                if cell in ("Moonpool", "LargeRoom")
                                and walls[part["wall_slot"]]["normal"][0]
                                else ""
                            )
                        )
                        if key in model_paths:
                            connection_path = (
                                "base-planner-models/"
                                + tech
                                + "-connection-"
                                + str(part["wall_slot"])
                                + ".bin"
                            )
                            connection_parts = [(model_paths[key], position, yaw)]
                            if combine(
                                connection_parts,
                                model_output / connection_path,
                            ):
                                part["connection_mesh"] = connection_path
                                part["connection_floorplan"] = (
                                    floorplan_from_geometry(connection_parts)
                                )
                    mesh_parts.append(part)
        if cell == "Corridor" and tech in corridor_defs:
            support = model_paths.get(corridor_defs[tech]["support"])
            if support:
                part_path = "base-planner-models/" + tech + "-foundation-support.bin"
                if combine([(support, center, 0)], model_output / part_path):
                    for part in mesh_parts:
                        if part["role"] == "exterior_support":
                            part["foundation_mesh"] = part_path
        if cell in ("Room", "LargeRoom"):
            # The normal exterior bottom has mounting openings. The game's
            # matching support assembly closes them; foundations use a separate
            # authored bottom rather than leaving those openings exposed.
            support = model_paths.get(cell + "AdjustableSupport")
            if support:
                part_path = "base-planner-models/" + tech + "-support.bin"
                if combine([(support, center, 0)], model_output / part_path):
                    mesh_parts.append(dict(mesh=part_path, role="exterior_support"))
            foundation = model_paths.get(cell + "ExteriorFoundationBottom")
            if foundation:
                part_path = "base-planner-models/" + tech + "-foundation-bottom.bin"
                if combine([(foundation, center, 0)], model_output / part_path):
                    for part in mesh_parts:
                        if part["role"] == "exterior_floor":
                            part["foundation_mesh"] = part_path
        mesh_variants = {}
        floorplan_variants = {}
        for owner, key in variant_templates.get(tech, {}).items():
            if key not in model_paths:
                continue
            variant_path = "base-planner-models/" + tech + "-" + owner + ".bin"
            position = [0, 0, -size[2] * 0.5] if owner == "Corridor" else [0, 0, 0]
            # Observatory/map-room side geometry uses FaceRotation (East=0),
            # while the planner's boundary-facing anchors use North=0.
            variant_yaw = 90 if owner == "Observatory" else 0
            variant_parts = [(model_paths[key], position, variant_yaw)]
            if combine(variant_parts, model_output / variant_path):
                mesh_variants[owner] = variant_path
                floorplan_variants[owner] = floorplan_from_geometry(variant_parts)
        if tech == "BaseWaterPark":
            # Ceiling/floor piece depends on stacking and dome state
            # (Base.BuildRoomGeometry/BuildLargeRoomGeometry): a tank
            # continuing into the room above uses the Middle pieces,
            # under a glass dome the GlassDome ceiling, under another
            # room the Glass ceiling, otherwise the Top/Bottom caps.
            ceilings = {
                "Room": {
                    "Top": "RoomWaterParkCeilingTop",
                    "Glass": "RoomWaterParkCeilingGlass",
                    "GlassDome": "RoomWaterParkCeilingGlassDome",
                    "Middle": "RoomWaterParkCeilingMiddle",
                },
                "LargeRoom": {
                    "Top": "LargeRoomWaterParkCeilingTop",
                    "Glass": "LargeRoomWaterParkCeilingGlass",
                    "GlassDome": "LargeRoomWaterParkCeilingGlassDome",
                    "Middle": "LargeRoomWaterParkCeilingMiddle",
                    "MiddleTop": "LargeRoomWaterParkCeilingMiddleTop",
                    "TopMiddle": "LargeRoomWaterParkCeilingTopMiddle",
                    "MiddleMiddle": "LargeRoomWaterParkCeilingMiddleMiddle",
                },
            }
            floors = {
                "Room": {
                    "Bottom": "RoomWaterParkFloorBottom",
                    "Middle": "RoomWaterParkFloorMiddle",
                },
                "LargeRoom": {
                    "Bottom": "LargeRoomWaterParkFloorBottom",
                    "Middle": "LargeRoomWaterParkFloorMiddle",
                    "MiddleBottom": "LargeRoomWaterParkFloorMiddleBottom",
                    "BottomMiddle": "LargeRoomWaterParkFloorBottomMiddle",
                    "MiddleMiddle": "LargeRoomWaterParkFloorMiddleMiddle",
                },
            }
            bases = {
                "Room": ["RoomWaterParkTop", "RoomWaterParkBottom"],
                "LargeRoom": ["LargeRoomWaterParkWalls"],
            }
            for owner in ("Room", "LargeRoom"):
                for ceiling_name, ceiling_key in ceilings[owner].items():
                    for floor_name, floor_key in floors[owner].items():
                        keys = bases[owner] + [ceiling_key, floor_key]
                        parts = [
                            (model_paths[key], [0, 0, 0], 0)
                            for key in keys
                            if key in model_paths
                        ]
                        if owner == "Room" and "RoomWaterParkSide" in model_paths:
                            parts += [
                                (model_paths["RoomWaterParkSide"], [0, 0, 0], yaw)
                                for yaw in (0, 90, 180, 270)
                            ]
                        variant_key = f"{owner}:{ceiling_name}:{floor_name}"
                        variant_path = (
                            "base-planner-models/"
                            + tech
                            + "-"
                            + variant_key.replace(":", "-")
                            + ".bin"
                        )
                        if combine(parts, model_output / variant_path):
                            mesh_variants[variant_key] = variant_path
                            floorplan_variants[variant_key] = (
                                floorplan_from_geometry(parts)
                            )
                # Plain owner key stays the unstacked default.
                default_key = f"{owner}:Top:Bottom"
                if default_key in mesh_variants:
                    mesh_variants[owner] = mesh_variants[default_key]
                    floorplan_variants[owner] = floorplan_variants[default_key]
        if tech == "BaseLadder":
            # Default mesh is the built room ladder (both halves), not
            # the white ghost prefab. Parent-specific variants below
            # carry the large-room and corridor halves.
            room_ladder = ladder_mesh_parts(model_paths, size).get("Room")
            if room_ladder:
                geometry = room_ladder
        if tech == "BaseWaterPark":
            geometry = [
                (model_paths[k], [0, 0, 0], 0)
                for k in [
                    "RoomWaterParkTop",
                    "RoomWaterParkBottom",
                    "RoomWaterParkCeilingTop",
                    "RoomWaterParkFloorBottom",
                ]
                if k in model_paths
            ]
            geometry += (
                [
                    (model_paths["RoomWaterParkSide"], [0, 0, 0], yaw)
                    for yaw in (0, 90, 180, 270)
                ]
                if "RoomWaterParkSide" in model_paths
                else []
            )
        if cell and not catalog_only:
            cell_entry = merge_physics(
                [
                    transform_physics(
                        generator_physics.get(str(path), {}), position, yaw
                    )
                    for path, position, yaw in geometry
                    if path
                ]
            )
        relative = "base-planner-models/" + tech + ".bin"
        bounds = (
            combine(
                [
                    part
                    for i, part in enumerate(geometry)
                    if cover_metadata.get(i, {}).get("role") != "exterior_support"
                    and not (
                        part[0]
                        and (
                            "InteriorTopGlass" in part[0].stem
                            or "InteriorTopHole" in part[0].stem
                            or "InteriorBottomHole" in part[0].stem
                        )
                    )
                ],
                model_output / relative,
            )
            if geometry
            else None
        )
        body_mesh = ""
        mesh_parts = []
        if (
            cell
            in (
                "Room",
                "LargeRoom",
                "Moonpool",
                "Corridor",
                "MapRoom",
                "ControlRoom",
                "MoonpoolExpansionE",
            )
            and geometry
        ):
            # Keep a complete fallback mesh, but expose authored replaceable wall,
            # ceiling and floor pieces so fitting windows/doors never leaves a
            # closed white panel behind them in the planner.
            body_mesh = "base-planner-models/" + tech + "-body.bin"
            if not combine(geometry[:1], model_output / body_mesh):
                body_mesh = ""
            for part_index, (file, position, yaw) in enumerate(geometry[1:], 1):
                role = (
                    "wall"
                    if wall_start <= part_index < wall_start + len(walls)
                    else (
                        "roof"
                        if "ExteriorTop" in file.stem
                        else "exterior_floor"
                        if "ExteriorBottom" in file.stem
                        else "interior_roof_glass"
                        if "InteriorTopGlass" in file.stem
                        else interior_hole_role(file.stem)
                        if "InteriorTopHole" in file.stem
                        or "InteriorBottomHole" in file.stem
                        else "interior_roof"
                        if "InteriorTop" in file.stem
                        else "interior_floor"
                        if "InteriorBottom" in file.stem
                        else "floor"
                    )
                    if file
                    else "other"
                )
                part_path = (
                    "base-planner-models/" + tech + "-part-" + str(part_index) + ".bin"
                )
                if file and combine([(file, position, yaw)], model_output / part_path):
                    part = dict(
                        mesh=part_path,
                        role=role,
                        wall_slot=part_index - wall_start if role == "wall" else None,
                    )
                    part.update(cover_metadata.get(part_index, {}))
                    if cell == "Corridor" and role == "wall":
                        # Label the authored CorridorCap explicitly so the
                        # planner can drop it at a connected face without
                        # mistaking it for a room wall panel.
                        part["connection_cap"] = True
                    if cell == "Corridor" and part["role"] in (
                        "ceiling_cover",
                        "floor_cover",
                    ):
                        # The native opened insert retains the surround/frame;
                        # dropping the complete square leaves a visible gap.
                        opened = model_paths.get(file.stem.replace("Closed", "Opened"))
                        if opened:
                            opened_path = (
                                "base-planner-models/"
                                + tech
                                + "-opened-"
                                + str(part_index)
                                + ".bin"
                            )
                            if combine([(opened, position, yaw)], model_output / opened_path):
                                part["opened_mesh"] = opened_path

                    if role == "wall" and cell != "Corridor":
                        key = (
                            cell
                            + "CorridorConnector"
                            + (
                                "Short"
                                if cell in ("Moonpool", "LargeRoom")
                                and walls[part["wall_slot"]]["normal"][0]
                                else ""
                            )
                        )
                        if key in model_paths:
                            connection_path = (
                                "base-planner-models/"
                                + tech
                                + "-connection-"
                                + str(part["wall_slot"])
                                + ".bin"
                            )
                            connection_parts = [(model_paths[key], position, yaw)]
                            if combine(
                                connection_parts,
                                model_output / connection_path,
                            ):
                                part["connection_mesh"] = connection_path
                                part["connection_floorplan"] = (
                                    floorplan_from_geometry(connection_parts)
                                )
                    mesh_parts.append(part)
        if cell == "Corridor" and tech in corridor_defs:
            support = model_paths.get(corridor_defs[tech]["support"])
            if support:
                part_path = "base-planner-models/" + tech + "-foundation-support.bin"
                if combine([(support, center, 0)], model_output / part_path):
                    for part in mesh_parts:
                        if part["role"] == "exterior_support":
                            part["foundation_mesh"] = part_path
        if cell in ("Room", "LargeRoom"):
            # The normal exterior bottom has mounting openings. The game's
            # matching support assembly closes them; foundations use a separate
            # authored bottom rather than leaving those openings exposed.
            support = model_paths.get(cell + "AdjustableSupport")
            if support:
                part_path = "base-planner-models/" + tech + "-support.bin"
                if combine([(support, center, 0)], model_output / part_path):
                    mesh_parts.append(dict(mesh=part_path, role="exterior_support"))
            foundation = model_paths.get(cell + "ExteriorFoundationBottom")
            if foundation:
                part_path = "base-planner-models/" + tech + "-foundation-bottom.bin"
                if combine([(foundation, center, 0)], model_output / part_path):
                    for part in mesh_parts:
                        if part["role"] == "exterior_floor":
                            part["foundation_mesh"] = part_path
        mesh_variants = {}
        floorplan_variants = {}
        for owner, key in variant_templates.get(tech, {}).items():
            if key not in model_paths:
                continue
            variant_path = "base-planner-models/" + tech + "-" + owner + ".bin"
            position = [0, 0, -size[2] * 0.5] if owner == "Corridor" else [0, 0, 0]
            # Observatory/map-room side geometry uses FaceRotation (East=0),
            # while the planner's boundary-facing anchors use North=0.
            variant_yaw = 90 if owner == "Observatory" else 0
            variant_parts = [(model_paths[key], position, variant_yaw)]
            if combine(variant_parts, model_output / variant_path):
                mesh_variants[owner] = variant_path
                floorplan_variants[owner] = floorplan_from_geometry(variant_parts)
        if tech == "BaseWaterPark":
            for owner, keys in {
                "Room": [
                    "RoomWaterParkTop",
                    "RoomWaterParkBottom",
                    "RoomWaterParkCeilingTop",
                    "RoomWaterParkFloorBottom",
                ],
                "LargeRoom": [
                    "LargeRoomWaterParkWalls",
                    "LargeRoomWaterParkCeilingTop",
                    "LargeRoomWaterParkFloorBottom",
                ],
            }.items():
                parts = [
                    (model_paths[key], [0, 0, 0], 0)
                    for key in keys
                    if key in model_paths
                ]
                if owner == "Room" and "RoomWaterParkSide" in model_paths:
                    parts += [
                        (model_paths["RoomWaterParkSide"], [0, 0, 0], yaw)
                        for yaw in (0, 90, 180, 270)
                    ]
                variant_path = "base-planner-models/" + tech + "-" + owner + ".bin"
                if combine(parts, model_output / variant_path):
                    mesh_variants[owner] = variant_path
                    floorplan_variants[owner] = floorplan_from_geometry(parts)
        if tech == "BaseLadder":
            for owner, parts in ladder_mesh_parts(model_paths, size).items():
                variant_path = "base-planner-models/" + tech + "-" + owner + ".bin"
                if combine(parts, model_output / variant_path):
                    mesh_variants[owner] = variant_path
                    floorplan_variants[owner] = floorplan_from_geometry(parts)
        partition_meshes = {}
        partition_floorplans = {}
        if tech in ("BasePartition", "BasePartitionDoor"):
            for key in sorted(k for k in model_paths if k.startswith("Partition")):
                part_path = "base-planner-models/partition-" + key + ".bin"
                partition_parts = [(model_paths[key], [0, 0, 0], 0)]
                if combine(partition_parts, model_output / part_path):
                    partition_meshes[key] = part_path
                    partition_floorplans[key] = floorplan_from_geometry(
                        partition_parts
                    )
        opening_meshes = {}
        opening_connection_floorplan = {}
        if cell == "Observatory":
            for role, key in [
                ("opening_cover_mesh", "ObservatoryCoverSide"),
                ("opening_connection_mesh", "ObservatoryCorridorConnector"),
            ]:
                if key not in model_paths:
                    continue
                part_path = "base-planner-models/" + tech + "-" + role + ".bin"
                opening_parts = [(model_paths[key], [0, 0, 0], 0)]
                if combine(opening_parts, model_output / part_path):
                    opening_meshes[role] = part_path
                    if role == "opening_connection_mesh":
                        opening_connection_floorplan = floorplan_from_geometry(
                            opening_parts
                        )
        icon = icon_index.get(tech)
        icon_path = ""
        if icon and (icon_root / icon).is_file():
            icon_path = "base-planner-models/icons/" + tech + ".png"
            shutil.copy2(icon_root / icon, model_output / icon_path)
        allowed = []
        if occupancy == "center":
            allowed = ["Room", "LargeRoom"]
        elif occupancy == "console":
            allowed = ["Moonpool"]
        elif occupancy == "wall":
            allowed = [
                "Room",
                "LargeRoom",
                "Moonpool",
                "Corridor",
                "MapRoom",
                "ControlRoom",
                "MoonpoolExpansionE",
            ]
        elif occupancy == "ceiling":
            allowed = ["Room"] if face_name == "GlassDome" else ["LargeRoom"]
        elif occupancy in ("partition", "partition_door"):
            allowed = ["LargeRoom"]
        elif occupancy == "ladder":
            allowed = ["Room", "LargeRoom", "Corridor"]
        if face_name == "FiltrationMachine":
            allowed = ["Room", "LargeRoom"]
        if tech == "BaseHatch" and "Observatory" not in allowed:
            allowed.append("Observatory")
        # Serialized corridor-ghost flag; the tech-name check is only
        # a fallback for imports whose scalar capture did not carry it.
        glass_flag = (
            doc.get("scalars", {}).get("BaseAddCorridorGhost", {}).get("isGlass")
        )
        floorplan = floorplan_from_geometry(
            [
                part
                for i, part in enumerate(geometry)
                if cover_metadata.get(i, {}).get("role") != "exterior_support"
            ],
            connections,
        )
        piece = dict(
            **opening_meshes,
            wall_replacement=(tech == "BasePlanter" and main in model_paths),
            id=recipe["id"],
            tech=tech,
            name=recipe["name"],
            builder_group=group,
            category=[
                lang.get(
                    "Group" + group, re.sub(r"(?<=[a-z])(?=[A-Z])", " ", group)
                )
            ],
            order=piece_order,
            recipe_id=recipe["id"],
            icon=icon_path,
            mesh=relative if bounds else "",
            body_mesh=body_mesh,
            mesh_parts=mesh_parts,
            mesh_variants=mesh_variants,
            floorplan_variants=floorplan_variants,
            partition_meshes=partition_meshes,
            partition_floorplans=partition_floorplans,
            opening_connection_floorplan=opening_connection_floorplan,
            bounds=bounds or [0] * 6,
            grid_cells=[
                [x, y, z]
                for x in range(dims[0])
                for y in range(dims[1])
                for z in range(dims[2])
            ]
            if cell
            else [],
            connectors=connections,
            walls=walls,
            wall_slots=len(walls),
            center_slots=4 if cell == "LargeRoom" else 1,
            cell_type=cell,
            kind=kind,
            occupancy=occupancy,
            glass=glass_flag if isinstance(glass_flag, bool) else "Glass" in tech,
            face_type=face_name,
            allowed_on=allowed,
            collision_bounds=bounds_from_document(doc),
            integrity=0,
            power={},
            constructable=doc.get("scalars", {}).get(
                "Constructable", doc.get("scalars", {}).get("ConstructableBase", {})
            ),
            model_status="Imported game generator/prefab meshes"
            if bounds
            else "No supported visible model was resolved from this game prefab",
            floorplan=floorplan,
        )
        return piece, cell_entry

    assembly_jobs = []
    piece_order = 0
    for tech, group, category in order:
        assembly_jobs.append((piece_order, tech, group, category))
        if by_tech.get(tech):
            piece_order += 1

    def assembly_progress(completed, job, _result, error):
        if error is not None:
            return
        print(
            json.dumps(
                dict(
                    event="base-planner-assembly",
                    tech=job[1],
                    completed=completed,
                    total=len(order),
                )
            ),
            flush=True,
        )

    for job, assembled in zip(
        assembly_jobs,
        _parallel_map(assemble, assembly_jobs, workers, assembly_progress),
    ):
        if assembled is None:
            continue
        piece, cell_entry = assembled
        pieces.append(piece)
        if cell_entry is not None:
            cell_physics[job[1]] = cell_entry
    for piece in pieces:
        tech = piece["tech"]
        data = prefab_physics.get(tech)
        if piece["kind"] == "base_cell":
            # Placement queries come from the builder prefab; obstacles come from
            # the actual generated surfaces at their authored offsets.
            assembled = cell_physics.get(tech, {})
            data = dict(
                data or {},
                physical_colliders=assembled.get("physical_colliders", []),
                physics_complete=(
                    not (data or {}).get("collision_queries")
                    or (data or {}).get("physics_complete", False)
                )
                and assembled.get("physics_complete", False),
                physics_unsupported=sorted(
                    set(
                        (data or {}).get("physics_unsupported", [])
                        + assembled.get("physics_unsupported", [])
                    )
                ),
            )
        if data:
            piece.update(data)
            # Exact OBB queries replace the old document-only AABB fallback.
            piece["collision_bounds"] = []
    status("Resolving base placement, integrity and power rules", 0.8)
    # Texture export only reads assembled models; rules only read
    # evidence/prefab data and mutate pieces.  Overlap them.
    texture_error = []

    def textures():
        try:
            export_textures(args, output, work, workers=workers)
        except BaseException as error:  # noqa: BLE001 - re-raised below
            texture_error.append(error)

    texture_thread = None
    if not catalog_only and only in (None, "builder-models"):
        status("Preparing base model textures", 0.82)
        texture_thread = threading.Thread(target=textures, daemon=True)
        texture_thread.start()
    # Rules are required, not optional: any failure here (missing module,
    # unreadable evidence, empty tables) fails the stage instead of
    # publishing a catalog whose placement/power totals are silently
    # empty. The texture thread is still joined before raising.
    try:
        # Models mode publishes geometry/textures/icons only;
        # placement/integrity/power rules are not resolved there.
        # Catalogue mode still applies rules because apply_rules
        # also normalises catalogue fields (partition kind/
        # occupancy/allowed_on, face/cell names).
        rules = (
            {}
            if only == "builder-models"
            else apply_rules(pieces, base, prefabs, evidence, args, built_components)
        )
    finally:
        if texture_thread is not None:
            texture_thread.join()
    if texture_error:
        raise texture_error[0]
    floorplan_counts = (
        validate_floorplans(pieces)
        if only in (None, "builder-catalogue")
        else {}
    )
    result = dict(
        schema_version=1,
        floorplan_version=FLOORPLAN_VERSION,
        game_id=profile.id,
        cell_size=size,
        pieces=pieces,
        recipes=recipes,
        rules=rules,
        source_assembly_sha256=source_hash,
        geometry_note="Static default cell assemblies; dynamic doors/openings follow planner placement state separately.",
    )
    status("Writing base catalog, connections and model references", 0.97)
    document = split_document(result, only)
    filename = {
        None: "base-planner.json",
        "builder-catalogue": "builder-catalogue.json",
        "placement-rules": "placement-rules.json",
    }.get(only)
    if filename is not None:
        (output / filename).write_text(
            json.dumps(document, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )
    print(
        json.dumps(
            dict(
                event="base-planner",
                pieces=len(pieces),
                models=sum(bool(p["mesh"]) for p in pieces),
                floorplan_version=FLOORPLAN_VERSION,
                floorplan_counts=floorplan_counts,
            )
        ),
        flush=True,
    )
    return document


def extract(args):
    with _installed_index_cache():
        return _extract(args)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ["game", "output", "work", "assetstudio", "schema-probe"]:
        p.add_argument("--" + name, type=Path, required=True)
    p.add_argument("--data", type=Path)
    p.add_argument("--events", type=Path)
    p.add_argument("--dotnet", default="dotnet")
    p.add_argument("--model-cache", type=Path)
    p.add_argument("--catalog-only", action="store_true")
    p.add_argument("--only", choices=BASE_PLANNER_PARTS)
    p.add_argument("--wait-file", type=Path)
    extract(p.parse_args())


if __name__ == "__main__":
    main()
