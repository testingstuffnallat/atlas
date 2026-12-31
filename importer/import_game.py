#!/usr/bin/env python3
"""Build Atlas runtime data from the user's game, never from bundled game exports.

All game files are read-only. Scratch work and generated evidence remain private
under the output's sibling .import-work directory. Final datasets activate only
after validation; failed/cancelled imports retain the last complete dataset.
"""

from __future__ import annotations
import ast, copy, random, re, array, concurrent.futures, hashlib, json, math, os, shutil, signal, struct, subprocess, sys, time, uuid, threading, weakref
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import fs_ops
from timing import format_duration, format_elapsed

HERE = fs_ops.normalize_windows_path(Path(__file__).resolve().parent)
APP = HERE.parent
sys.path.insert(0, str(APP / "tools"))
import cache_key
from game_profile import legacy_profile, profile_for_game_root, profile_for_id
SCHEMA_VERSION = 1

# Mirrors src/storage.rs: operating systems and file managers drop
# these into folders that otherwise look empty. They are not imported
# data and must not make a fresh dataset look like another game's.
IGNORABLE_METADATA_NAMES = {
    ".ds_store",
    ".localized",
    "icon\r",
    ".fseventsd",
    ".spotlight-v100",
    ".trashes",
    ".temporaryitems",
    "thumbs.db",
    "ehthumbs.db",
    "desktop.ini",
    "$recycle.bin",
    "system volume information",
}


REQUIRED_FILES = [
    "metadata.json",
    "objects.bin",
    "slots.bin",
    "biomes.bin",
    "catalog.json",
    "cave-batches.json",
    "depth-islands.bin",
    "depth-surface.bin",
    "depth-jellyshroom.bin",
    "depth-lost-river.bin",
    "depth-ilz.bin",
    "depth-lava-lakes.bin",
    "cave-interval-offsets.bin",
    "cave-intervals.bin",
    "small-cave-groups.bin",
    "small-cave-surface-groups.bin",
    "small-cave-surface-ceilings.bin",
    "lifepod-start-mask.bin",
    "aurora-shape.json",
    "aurora-hazards.json",
    "sea-treader-paths.json",
    "mvb-placement.json",
    "mvb-placement-mask.bin",
    "overlay-sites.json",
    "tech-info.json",
    "object-capabilities.json",
    "entity-identifiers.json",
]


# Targeted story prefab scan for Events: prefab bundles whose stem
# names a terminal, teleporter, story or goal component are dumped
# so serialized StoryGoal trigger references inside them (for
# example a teleporter terminal's onUseGoal) can publish referenced
# empty placeholders. This is an explicit targeted rule, documented
# in docs/TARGETED_RULES.md. It is bounded and cached through the
# asset export cache; exceeding the cap fails loudly rather than
# silently scanning a subset.
TARGETED_STORY_PREFAB = re.compile(r"(terminal|teleporter|story|goal|pda|databox|download)", re.I)
TARGETED_STORY_PREFAB_CAP = 512

# Main-scene MonoBehaviour dump shared by the PDAData consumers
# (encyclopedia, events, planning, scanner metadata), so one cached
# export serves them all. Besides the goal tables and PDAData it
# names the scene component types that carry serialized StoryGoal
# fields: authored terminals, PDA pickups and story objects placed
# in the scene override their goal key per instance, so the prefab
# bundle alone does not carry the route. The type list is the
# decompiled set of StoryGoal-field holders, documented in
# docs/TARGETED_RULES.md; listener-only fields among them are
# filtered by the event extractor, not here.
MAIN_SCENE_DUMP_FILTER = (
    "Player,GameData,PDAData,WaterBiomeManager,WaterTemperatureSimulation,"
    "DayNightCycle,GoalData,StoryGoal,OnGoalUnlockData,"
    "StoryHandTarget,BlueprintHandTarget,PrecursorDisableGunTerminal,"
    "PrecursorTeleporterActivationTerminal,Incubator,EscapePod,"
    "LaunchRocket,TimeCapsuleHandScanner,CuteFish,SeaEmperor,EnzymeBall,"
    "LeakingRadiation,AuroraWarnings,PrecursorGunCentralColumn,TeleportCommandData"
)


def targeted_story_prefab_bundles(bundles):
    """Prefab bundles selected for the targeted story scan."""
    selected = sorted(
        path
        for path in Path(bundles).glob("*.prefab_*.bundle")
        if TARGETED_STORY_PREFAB.search(path.name.split(".prefab_")[0])
    )
    if len(selected) > TARGETED_STORY_PREFAB_CAP:
        raise ValueError(
            f"Targeted story prefab scan matched {len(selected)} bundles, "
            f"over the cap of {TARGETED_STORY_PREFAB_CAP}; refusing a partial scan"
        )
    return selected


def terrain_worker_default(cpu_count=None):
    """Default full-terrain mesher workers: CPUs minus two, capped at eight.

    Halving the mesher count made mesher production itself the gate in
    dense terrain (logged production summed 707s of CPU on an M2 Pro,
    a 141s floor over five workers before head-of-line variance), while
    meshers block on prefetch credits whenever consumers lag, so eight
    workers cost little when consumption is the gate. Mirrored in
    tools/extract_full_terrain.py; keep the two in step.
    """
    cpu = cpu_count if cpu_count is not None else (os.cpu_count() or 2)
    budget = cache_key.cpu_budget()
    if budget:
        cpu = min(cpu, budget + 2)
    return min(8, max(1, cpu - 2))


def material_sampling_summary(report, tile_reports=()):
    """One log line summarising terrain material sampling work.

    Probe stages show how far vertices had to search for a solid voxel
    (0 = nearest corners, then inward/outward radii, then axis probes), so
    a slow sampling stage can be attributed without rerunning it.
    """
    reports = [report, *tile_reports]
    vertices = sum(item.get("vertex_count", 0) for item in reports)
    unmapped = sum(item.get("unmapped_vertices", 0) for item in reports)
    stages = {}
    for item in reports:
        for stage, count in (item.get("probe_stages") or {}).items():
            stages[str(stage)] = stages.get(str(stage), 0) + count
    stage_text = " ".join(
        f"{stage}:{stages[stage]:,}" for stage in sorted(stages, key=int)
    )
    return (
        f"Terrain material sampling: {vertices:,} vertices in "
        f"{len(tile_reports):,} tiles, {unmapped:,} unmapped, "
        f"probe stages {stage_text or 'none'}"
    )


REFERENCE_TYPES = "Warper,WarperSpawner,WarperMeleeAttack,WarperLastTarget,WarpBall,Base,BaseHullStrength,SolarPanel,ThermalPlant,BaseBioReactor,BaseNuclearReactor,KnownTech,PDAEncyclopedia,PDAScanner,Knife,HeatBlade,StasisRifle,RepulsionCannon,PropulsionCannon,PowerSource"
PLANNING_TYPES = "MapRoomFunctionality,BaseBioReactor,BaseNuclearReactor,DayNightCycle,WaterTemperatureSimulation"
FIELD_GUIDE_TYPES = "Eatable,Survival,GrowingPlant,Plantable,FruitPlant,PickPrefab,WaterParkCreature,WaterParkCreatureData,WaterPark,CreatureDeath,Stalker,SeaTreader,SeaTreaderSounds"
EVENT_TYPES = "Story.StoryGoal,Story.StoryGoalManager,Story.StoryGoalScheduler,Story.ItemGoal,Story.ItemGoalTracker,Story.BiomeGoal,Story.BiomeGoalTracker,Story.LocationGoal,Story.LocationGoalTracker,Story.CompoundGoal,Story.OnGoalUnlock,StoryGoalCustomEventHandler,CrashedShipExploder,SeaEmperor,SeaEmperorTeleporterTrigger,PrecursorGunStoryEvents,Radio,Story.GoalType,LeakingRadiation,Story.UnlockBlueprintData,Story.UnlockItemData,Story.UnlockSignalData,Incubator,IntroLifepodDirector,LaunchRocket,SubFire"


class ImportCancelled(Exception):
    pass


class DependencyFailed(Exception):
    """A section's required fresh input was not published by its producer.

    Distinct from ImportCancelled: nobody cancelled, and independent
    sections are unaffected. Only the genuinely dependent section
    fails, preserving its previously published data.
    """


_activity = ("Preparing Import", "Preparing Import", time.monotonic())
_emit_lock = threading.Lock()
_import_started = time.monotonic()


def emit(event="progress", **values):
    global _activity
    with _emit_lock:
        if event == "progress" and values.get("message"):
            _activity = (
                values.get("stage", "Importing"),
                values["message"],
                time.monotonic(),
            )
        values.setdefault(
            "elapsed_seconds", round(time.monotonic() - _import_started, 3)
        )
        print(json.dumps(dict(event=event, **values)), flush=True)


def plain_tool_label(name: str) -> str:
    """Plain Title Case progress label for an internal tool
    script name; the raw filename never reaches the UI."""
    known = {
        "extract_world_origin.py": "World Origin",
        "extract_full_terrain.py": "Full Terrain",
        "extract_event_audio.py": "Event Audio",
        "extract_world.py": "Objects and Biomes",
        "extract_cave_batches.py": "Caves",
        "extract_startmask.py": "Lifepod Spawn Area",
        "prepare_placeholder_census.py": "Nested Objects",
        "extract_overlay_sites.py": "Map Sites",
        "augment_object_catalog.py": "Object Catalogue",
        "augment_placeholder_objects.py": "Nested Objects",
        "extract_tech_info.py": "Technology Data",
        "augment_ion_cubes.py": "Ion Cubes",
        "extract_object_capabilities.py": "Object Properties",
        "build_entity_identifiers.py": "Object Names",
        "build_catalog.py": "Object Catalogue",
        "extract_aurora_hazards.py": "Aurora Hazards",
        "extract_routes_placement.py": "Routes and Placement",
    }
    if name in known:
        return known[name]
    words = name.removesuffix(".py").replace("-", "_").split("_")
    if words and words[0] in {"extract", "prepare", "build", "sample", "assemble", "augment", "decode"}:
        words = words[1:]
    return " ".join(word.capitalize() for word in words if word) or "Import Data"

def concise_failure_message(message, label=None):
    text = str(message or "")
    if "assembly architecture is not compatible" in text:
        return f"{label or 'Game Schema'} failed: .NET architecture incompatible"
    if "filename, directory name, or volume label syntax is incorrect" in text:
        return f"{label or 'AssetStudio'} export failed: invalid Windows path syntax"
    if "-1073741502" in text or "3221225794" in text or "0xc0000142" in text.lower():
        return f"{label or 'Import'} failed: Windows helper startup failed (DLL initialisation)"
    # First meaningful line only; full command/log/traceback stays in log.
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    line = next((line for line in lines if not line.startswith(("COMMAND ", "Traceback", 'File "'))), "")
    line = re.sub(r"\s+See\s+(?:[A-Za-z]:\\|/|\\\\)\S+.*$", "", line)
    line = re.sub(r"(?<![\w/])(?:[A-Za-z]:\\|\\\\[^\s]+\\|/[^\s]+/)[^\s:'\"]+", "<path>", line)
    line = re.sub(r"Also Required data failed to import:.*", "Required data failed to import", line)
    if len(line) > 240:
        line = line[:237].rstrip() + "..."
    return line or f"{label or 'Import'} failed"


def child_failure_detail(text):
    """Last exception/error line from a child process log tail.

    The full traceback stays in the raw import log; this one line is
    what reaches the orchestrator log and failure summary, so a child
    dying on an import error names the missing module instead of
    leaving only an exit code.
    """
    lines = [line.strip() for line in str(text or "").splitlines() if line.strip()]
    if "Traceback (most recent call last):" in lines:
        # Shared-log ranges can contain an earlier parallel child's
        # traceback; the failing child's is the last one in range.
        last = len(lines) - 1 - lines[::-1].index(
            "Traceback (most recent call last):"
        )
        lines = lines[last + 1:]
    for line in reversed(lines):
        if line.startswith(('File "', "COMMAND ", "[")) or set(line) <= {"^", "~", " "}:
            continue
        if re.match(r"^[A-Za-z_][\w.]*(Error|Exception|Exit|Interrupt)\b", line) or "Error:" in line:
            return concise_failure_message(line)
    return ""


def game_id(root):
    return profile_for_game_root(root).id


# Accept the selected installation layout, then use one normalized root throughout extraction.
def normalize_game(selected: Path):
    selected = fs_ops.normalize_windows_path(fs_ops.normalize_windows_path(selected).expanduser().resolve())
    candidates = [
        selected,
        selected / "Subnautica_Data",
        selected / "Contents/Resources/Data",
        selected / "Subnautica.app/Contents/Resources/Data",
    ]
    if selected.is_dir():
        candidates += list(selected.glob("*_Data")) + list(
            selected.glob("*.app/Contents/Resources/Data")
        )
    valid = []
    for root in candidates:
        if root in valid:
            continue
        if all(
            (root / p).exists()
            for p in [
                "Managed/Assembly-CSharp.dll",
                "resources.assets",
                "StreamingAssets/SNUnmanagedData/prefabs.db",
                "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json",
            ]
        ):
            game_id(root)
            valid.append(root)
    if len(valid) != 1:
        raise ValueError(
            "Select the game folder, its *_Data directory, or the macOS app containing Managed, resources.assets and StreamingAssets. This importer supports managed/Addressables game layouts; found "
            + str(len(valid))
            + " matching directories."
        )
    game = valid[0]
    bundles = [
        p
        for p in (game / "StreamingAssets/aa").glob("Standalone*")
        if p.is_dir() and next(p.glob("*.bundle"), None)
    ]
    if len(bundles) != 1:
        raise ValueError(
            "Expected one Standalone Addressables bundle directory in the selected game."
        )
    return fs_ops.normalize_windows_path(game), fs_ops.normalize_windows_path(bundles[0])


# Tile validation facts memoised by file identity. validate_view_mesh and
# validate_terrain_colours both decompress every detail tile (the second
# also SHA-256s it), and publish validation repeats both on a hardlink
# clone of the same tree. Keying by device/inode/size/mtime means a
# hardlinked clone reuses the first pass, while a copied or mutated tile
# (new inode or mtime) is always re-read and re-checked.
# Validator robustness caps. These are Atlas-chosen bounds, stated in
# docs/TARGETED_RULES.md: every validator file is stat-checked before
# it is read, reads stop one byte past the cap, and hashes stream.
# Legitimate imported files are far below the JSON caps; terrain and
# planner geometry caps match the vertex/index limits already enforced.
MAX_VALIDATOR_JSON_BYTES = 512 * 1024 * 1024
MAX_VALIDATOR_INDEX_BYTES = 64 * 1024 * 1024
MAX_VALIDATOR_BINARY_BYTES = 512 * 1024 * 1024
MAX_TERRAIN_BYTES = 400_000_040
MAX_VALIDATOR_TILES = 16384
MAX_VALIDATOR_MODELS = 16384


def _read_capped(path, limit, label):
    """Read a validator file only after a stat size check.

    Symlinks are rejected: staged import trees contain real files, and
    a link must not redirect validation (or later activation) outside
    the tree being checked.
    """
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"Missing {label}: {path.name}")
    if path.stat().st_size > limit:
        raise ValueError(f"Oversized {label}: {path.name}")
    with path.open("rb") as stream:
        raw = stream.read(limit + 1)
    if len(raw) > limit:
        raise ValueError(f"Oversized {label}: {path.name}")
    return raw


def _read_json_capped(path, limit=MAX_VALIDATOR_JSON_BYTES, label="JSON"):
    return json.loads(_read_capped(path, limit, label).decode("utf-8-sig"))


def _sha256_capped(path, limit=MAX_VALIDATOR_BINARY_BYTES, label="file"):
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"Missing {label}: {path.name}")
    if path.stat().st_size > limit:
        raise ValueError(f"Oversized {label}: {path.name}")
    digest = hashlib.sha256()
    total = 0
    with path.open("rb") as stream:
        while True:
            chunk = stream.read(1024 * 1024)
            if not chunk:
                break
            total += len(chunk)
            if total > limit:
                raise ValueError(f"Oversized {label}: {path.name}")
            digest.update(chunk)
    return digest.hexdigest()


_tile_facts_cache = {}
_tile_facts_lock = threading.Lock()


def _validation_workers(workers=None):
    if workers is not None:
        return max(1, workers)
    override = os.environ.get("ATLAS_VALIDATION_WORKERS", "")
    if override.isdigit():
        return min(16, max(1, int(override)))
    return cache_key.capped_workers(min(8, os.cpu_count() or 1))


def _tile_facts(source, compression, need_digest=False):
    """(length, header_ok, vertices, indices, sha256) of a decompressed tile.

    The digest is only computed for callers that check it, so a
    mesh-only validation does not pay to hash every tile; a later
    colour validation fills it in and subsequent passes reuse it.
    """
    before = source.stat()
    key = (
        before.st_dev,
        before.st_ino,
        before.st_size,
        before.st_mtime_ns,
        compression,
    )
    with _tile_facts_lock:
        facts = _tile_facts_cache.get(key)
    if facts is not None and (facts[4] is not None or not need_digest):
        return facts
    raw = _read_capped(source, MAX_TERRAIN_BYTES, "terrain tile")
    if compression == "zlib":
        import zlib

        decompressor = zlib.decompressobj()
        raw = decompressor.decompress(raw, MAX_TERRAIN_BYTES + 1)
        if len(raw) > MAX_TERRAIN_BYTES or decompressor.unconsumed_tail:
            raise ValueError("Oversized decompressed terrain tile")
    header_ok = len(raw) >= 40 and raw[:8] == b"ATLAS3D1"
    vertices, indices = (
        struct.unpack_from("<II", raw, 8) if header_ok else (None, None)
    )
    facts = (
        len(raw),
        header_ok,
        vertices,
        indices,
        hashlib.sha256(raw).hexdigest() if need_digest else None,
    )
    after = source.stat()
    if (after.st_dev, after.st_ino, after.st_size, after.st_mtime_ns) == key[:4]:
        with _tile_facts_lock:
            if len(_tile_facts_cache) >= 16384:
                _tile_facts_cache.clear()
            _tile_facts_cache[key] = facts
    return facts


def _parallel_tile_facts(jobs, workers):
    """Tile facts in job order; failures are returned, not raised, so the
    caller can raise the earliest failure in index order exactly as the
    serial loop did. zlib and hashlib release the GIL, and tile reads
    overlap, so threads give real parallelism here."""

    def run(job):
        if job is None:
            return None
        try:
            return _tile_facts(*job)
        except Exception as error:  # re-raised by the caller, in order
            return error

    if workers <= 1 or len(jobs) <= 1:
        return [run(job) for job in jobs]
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        return list(pool.map(run, jobs))


def validate_view_mesh(folder, workers=None):
    path = folder / "terrain.bin"
    data = _read_capped(path, MAX_TERRAIN_BYTES, "3D terrain")
    if len(data) < 40 or data[:8] != b"ATLAS3D1":
        raise ValueError("Invalid 3D terrain header")
    vertices, indices = struct.unpack_from("<II", data, 8)
    if (
        not 0 < vertices <= 10000000
        or not 0 < indices <= 36000000
        or indices % 3
        or len(data) != 40 + vertices * 24 + indices * 4
    ):
        raise ValueError("Truncated 3D terrain")
    bounds = struct.unpack_from("<6f", data, 16)
    if not all(math.isfinite(v) for v in bounds) or any(
        bounds[i] > bounds[i + 3] for i in range(3)
    ):
        raise ValueError("Invalid 3D terrain bounds")
    values = array.array("f")
    values.frombytes(data[40 : 40 + vertices * 24])
    refs = array.array("I")
    refs.frombytes(data[40 + vertices * 24 :])
    if sys.byteorder != "little":
        values.byteswap()
        refs.byteswap()
    if (
        any(not math.isfinite(v) or abs(v) > 10000 for v in values)
        or max(refs) >= vertices
    ):
        raise ValueError("Invalid 3D terrain geometry")
    index = _read_json_capped(folder / "index.json", MAX_VALIDATOR_INDEX_BYTES, "terrain index")
    if (
        index.get("version") != 1
        or index.get("vertices") != vertices
        or index.get("triangles") != indices // 3
    ):
        raise ValueError("3D terrain index does not match its geometry")
    tiles = index.get("tiles", [])
    if not isinstance(tiles, list) or len(tiles) > MAX_VALIDATOR_TILES:
        raise ValueError("Invalid terrain tile count")
    seen = set()
    jobs = []
    structural = {}
    for position, tile in enumerate(tiles):
        try:
            relative = Path(tile["file"])
            key = tile["key"]
            if key in seen or relative.is_absolute() or ".." in relative.parts:
                raise ValueError("Invalid terrain tile path or duplicate key")
            seen.add(key)
            source = folder / relative
            if source.is_symlink():
                raise ValueError("Terrain tile must not be a symbolic link")
            jobs.append((source, tile.get("compression"), False))
        except Exception as error:
            structural[position] = error
            jobs.append(None)
    facts = _parallel_tile_facts(jobs, _validation_workers(workers))
    for position, tile in enumerate(tiles):
        if position in structural:
            raise structural[position]
        result = facts[position]
        if isinstance(result, Exception):
            raise result
        length, header_ok, count, refs, _digest = result
        if not header_ok:
            raise ValueError("Invalid terrain tile header")
        if (
            count != tile["vertices"]
            or refs != tile["indices"]
            or refs % 3
            or length != 40 + count * 24 + refs * 4
        ):
            raise ValueError("Truncated terrain tile")
    return {"vertices": vertices, "triangles": indices // 3}


def validate_terrain_colours(data, workers=None):
    """Colour bindings belong to one exact mesh, while textures remain independently owned."""
    folder = data / "terrain-colours"
    doc = _read_json_capped(folder / "index.json", MAX_VALIDATOR_INDEX_BYTES, "terrain colour index")
    mesh = data / "mesh3d/terrain.bin"
    with mesh.open("rb") as stream:
        header = stream.read(16)
    if header[:8] != b"ATLAS3D1":
        raise ValueError("Invalid terrain colour mesh")
    vertices, indices = struct.unpack_from("<II", header, 8)
    if (
        doc.get("version") != 1
        or doc.get("vertex_count") != vertices
        or doc.get("index_count") != indices
    ):
        raise ValueError("Terrain colours do not match the viewing mesh")
    if doc.get("source_mesh_sha256") != _sha256_capped(
        mesh, MAX_TERRAIN_BYTES, "terrain colour mesh"
    ):
        raise ValueError(
            "Terrain colour bindings belong to another mesh; import terrain colours again"
        )
    if not 0 < vertices <= 10000000 or not 0 < indices <= 36000000:
        raise ValueError("Invalid terrain colour mesh counts")
    types = _read_capped(folder / "vertex-types.bin", vertices, "terrain material bindings")
    if len(types) != vertices:
        raise ValueError("Truncated terrain material bindings")
    materials = doc.get("materials", [])
    if not materials or len(materials) > 256:
        raise ValueError("Invalid terrain material palette")
    material_types = {
        material.get("type") for material in materials if isinstance(material, dict)
    }
    if (
        len(material_types) != len(materials)
        or not material_types - {0}
        or any(
            not isinstance(kind, int) or not 0 <= kind <= 255
            for kind in material_types
        )
    ):
        raise ValueError("Terrain material palette has no usable materials")
    if not set(types) <= material_types:
        raise ValueError("Terrain vertex references a missing material")
    if not any(
        isinstance(material, dict)
        and material.get("type")
        and any(material.get(key) for key in ("main", "side", "cap"))
        for material in materials
    ):
        # A palette with no albedo textures would leave the toggle enabled
        # but flat; fail the import instead of publishing it.
        raise ValueError("Terrain material palette contains no textures")
    if sum(1 for kind in types if kind) * 20 < len(types):
        # Type zero draws nothing; publishing a near-empty sample would
        # leave the map toggle enabled but blank instead of failing
        # the import. Legitimate samples map roughly half their vertices.
        raise ValueError(
            "Terrain textures contain almost no material data; "
            "the material sampling found no source terrain"
        )
    # The renderer also validates shader parameters; reject external texture paths before activation.
    for material in materials:
        if material is None:
            continue
        for key in ("main", "side", "cap"):
            texture = material.get(key)
            if not texture:
                continue
            name = texture.get("texture") if isinstance(texture, dict) else texture
            if not name:
                continue
            relative = Path(name)
            if (
                relative.is_absolute()
                or ".." in relative.parts
                or relative.suffix.lower() != ".png"
            ):
                raise ValueError("Invalid terrain texture path")
            target = folder / relative
            if not target.is_file() or folder.resolve() not in target.resolve().parents:
                raise ValueError("Missing terrain texture: " + name)
    tile_index = data / "mesh3d/index.json"
    tiles = (
        _read_json_capped(tile_index, MAX_VALIDATOR_INDEX_BYTES, "terrain index").get(
            "tiles", []
        )
        if tile_index.is_file()
        else []
    )
    if not isinstance(tiles, list) or len(tiles) > MAX_VALIDATOR_TILES:
        raise ValueError("Invalid terrain tile count")
    if tiles:
        sampling = _read_json_capped(
            folder / "material-sampling-index.json",
            MAX_VALIDATOR_INDEX_BYTES,
            "material sampling index",
        )
        bindings = {item["key"]: item for item in sampling.get("tiles", [])}
        jobs = []
        structural = {}
        reports = []
        for position, tile in enumerate(tiles):
            try:
                binding = bindings.get(tile["key"])
                if not binding:
                    raise ValueError("Missing terrain tile material bindings")
                relative = Path(binding["file"])
                if relative.is_absolute() or ".." in relative.parts:
                    raise ValueError("Invalid tile binding path")
                report = binding["report"]
                if (folder / relative).stat().st_size != tile["vertices"] or report[
                    "vertex_count"
                ] != tile["vertices"]:
                    raise ValueError("Truncated terrain tile material bindings")
                if not set(
                    _read_capped(
                        folder / relative,
                        tile["vertices"],
                        "terrain tile material bindings",
                    )
                ) <= material_types:
                    raise ValueError(
                        "Terrain tile vertex references a missing material"
                    )
                reports.append(report)
                jobs.append(
                    (data / "mesh3d" / tile["file"], tile.get("compression"), True)
                )
            except Exception as error:
                structural[position] = error
                reports.append(None)
                jobs.append(None)
        facts = _parallel_tile_facts(jobs, _validation_workers(workers))
        for position in range(len(tiles)):
            if position in structural:
                raise structural[position]
            result = facts[position]
            if isinstance(result, Exception):
                raise result
            if reports[position]["source_mesh_sha256"] != result[4]:
                raise ValueError(
                    "Terrain tile material bindings belong to another mesh"
                )
    return {"vertices": vertices, "materials": len(materials)}


# Validate a staged cache before activation; partially generated data must never replace the live cache.


# Own resumable scratch work, dependency configuration, and activation for a single import.
def resize_world_grid(data, width):
    if width not in (1024, 2048, 4096):
        raise ValueError("Unsupported terrain resolution")
    meta = json.loads((data / "metadata.json").read_text(encoding="utf-8-sig"))
    old = meta["width"]
    if old not in (1024, 2048, 4096) or meta["height"] != old:
        raise ValueError("Unsupported source biome dimensions")
    raw = (data / "biomes.bin").read_bytes()
    if len(raw) != old * old:
        raise ValueError("Invalid source biome grid")
    if old != width:
        columns = [min(old - 1, int((x + 0.5) * old / width)) for x in range(width)]
        result = bytearray()
        for y in range(width):
            offset = min(old - 1, int((y + 0.5) * old / width)) * old
            result.extend(raw[offset + x] for x in columns)
        (data / "biomes.bin").write_bytes(result)
    meta.update(width=width, height=width)
    (data / "metadata.json").write_text(json.dumps(meta) + "\n", encoding="utf-8")


def _entry_signature(path):
    """Identity for a data entry: relative paths, size, mtime, sampled hash.

    The sampled content hash catches a same-size rewrite inside the
    filesystem's mtime granularity, which size/mtime alone served
    from cache as if nothing had changed.
    """
    if path.is_file():
        stat = path.stat()
        return (
            (
                path.name,
                stat.st_size,
                stat.st_mtime_ns,
                cache_key.sampled_digest(path, stat.st_size),
            ),
        )
    return tuple(
        (
            item.relative_to(path).as_posix(),
            item.stat().st_size,
            item.stat().st_mtime_ns,
            cache_key.sampled_digest(item, item.stat().st_size),
        )
        for item in sorted(path.rglob("*"))
        if item.is_file()
    )


def _link_entry(source, destination, copy=False):
    """Hardlink (copy fallback) a file or tree; destination must not exist."""
    if source.is_dir():
        fs_ops.ensure_dir(destination, parents=True)
        for item in sorted(source.rglob("*")):
            target = destination / item.relative_to(source)
            if item.is_dir():
                fs_ops.ensure_dir(target, parents=True, exist_ok=True)
            elif item.is_file():
                fs_ops.ensure_dir(target.parent, parents=True, exist_ok=True)
                if copy:
                    shutil.copy2(item, target)
                else:
                    try:
                        os.link(item, target)
                    except OSError:
                        shutil.copy2(item, target)
    else:
        fs_ops.ensure_dir(destination.parent, parents=True, exist_ok=True)
        if copy:
            shutil.copy2(source, destination)
        else:
            try:
                os.link(source, destination)
            except OSError:
                shutil.copy2(source, destination)


# Per-stage code/input fingerprint specs for cached stages.
_STAGE_SPECS = {
    "terrain-colours-materials": {
        "methods": ["terrain_colour_materials"],
        "inputs": ["managed", "scene", "bundles", "catalog"],
        "binaries": ["assetstudio", "schema_probe", "terrain_probe"],
        "catalogs": [],
        "importer_modules": ["fs_ops.py"],
        "depends": [],
    },
}

_NATIVE_HELPERS = {
    "build_view_mesh",
    "raster_mesh_depth",
    "raster_cave_intervals",
    "build_small_caves",
}


def _source_groups(game, bundles, identity):
    """Game inputs grouped by what stages actually read.

    Identities are relative to the game root: moving the install does
    not invalidate anything, while a game update touching only world
    files, only resources.assets, only Managed DLLs or only the
    Addressables catalog invalidates exactly the sections reading that
    group.  Large files are stat-identified; the catalog, language
    file, prefab database and main assembly are content-hashed.
    """
    game, bundles = Path(game), Path(bundles)
    unmanaged = game / "StreamingAssets/SNUnmanagedData"
    return {
        "identity": identity,
        "managed": [
            cache_key.stat_identity(path, "Managed/" + path.name)
            for path in sorted((game / "Managed").glob("*.dll"))
        ]
        + [
            [
                "Managed/Assembly-CSharp.dll#sha256",
                cache_key.file_digest(game / "Managed/Assembly-CSharp.dll"),
            ]
        ],
        "scene": [
            cache_key.stat_identity(path, path.name)
            for pattern in ("*.assets", "*.assets.resS", "*.resS", "*.resource")
            for path in sorted(game.glob(pattern))
        ],
        "bundles": [bundles.name]
        + [
            cache_key.stat_identity(path, path.name)
            for path in sorted(bundles.glob("*.bundle"))
        ],
        "catalog": [
            [name, cache_key.file_digest(game / "StreamingAssets/aa" / name)]
            for name in ("catalog.json", "catalog.bin")
            if (game / "StreamingAssets/aa" / name).is_file()
        ],
        "world": cache_key.tree_stat_identity(
            unmanaged,
            include=lambda relative: not relative.startswith("LanguageFiles/"),
        )
        + [
            [
                "prefabs.db#sha256",
                cache_key.file_digest(unmanaged / "prefabs.db"),
            ]
        ],
        "language": [
            [
                "LanguageFiles/English.json#sha256",
                cache_key.file_digest(
                    unmanaged / "LanguageFiles/English.json"
                ),
            ]
        ],
        "audio": [
            cache_key.stat_identity(
                path, path.relative_to(game / "StreamingAssets").as_posix()
            )
            for path in sorted((game / "StreamingAssets").rglob("*.bank"))
        ],
    }


_importer_code_memo = {}


def _importer_code():
    """Function/assign source segments of this module, by name."""
    stat = Path(__file__).stat()
    memo_key = (stat.st_size, stat.st_mtime_ns)
    if memo_key in _importer_code_memo:
        return _importer_code_memo[memo_key]
    source = Path(__file__).read_text(encoding="utf-8-sig")
    tree = ast.parse(source)
    functions, assigns, imports = {}, {}, []
    for node in tree.body:
        if isinstance(node, (ast.Import, ast.ImportFrom)):
            imports.append(ast.get_source_segment(source, node))
        elif isinstance(node, ast.FunctionDef):
            functions[node.name] = node
        elif isinstance(node, ast.Assign):
            for target in node.targets:
                if isinstance(target, ast.Name):
                    assigns[target.id] = node
        elif isinstance(node, ast.ClassDef) and node.name == "Importer":
            for item in node.body:
                if isinstance(item, ast.FunctionDef):
                    functions[item.name] = item
    result = (source, functions, assigns, imports)
    _importer_code_memo.clear()
    _importer_code_memo[memo_key] = result
    return result


def _stage_code_digest(name, spec, identity="subnautica"):
    """Digest of the importer methods and tools producing a section.

    The method closure follows ``self.<method>()`` and bare function
    calls from the stage entry points (plus shared setup: ``__init__``
    decides the environment every section runs in, and the cache
    machinery itself decides the entry format), collects the tool
    files those methods name, and expands each tool through its
    sibling-import closure.  Editing an unrelated stage method or
    tool therefore leaves this section cached.  ``execute`` is not
    shared: it names every stage, and the entries/options it passes
    are already fingerprint payload.
    """
    source, functions, assigns, imports = _importer_code()
    # _STAGE_SPECS is hashed per-section via the payload, not whole:
    # editing another section's recipe must not invalidate this one.
    skip_assigns = {"_STAGE_SPECS"}
    seen, pending, segments, tool_names = set(), [], [], set()
    for entry in [
        "__init__",
        "cached_stage",
        "_cached_stage",
        "_stage_fingerprint",
        *spec["methods"],
    ]:
        if entry in functions:
            pending.append(entry)
    while pending:
        current = pending.pop()
        if current in seen:
            continue
        seen.add(current)
        node = functions[current]
        segments.append(ast.get_source_segment(source, node) or current)
        for child in ast.walk(node):
            if isinstance(child, ast.Call):
                # Only actual calls: a variable named ``main`` or
                # ``events`` must not pull in the like-named method,
                # and ``self.build`` is a property, not a stage.
                func = child.func
                if isinstance(func, ast.Name) and func.id in functions:
                    if func.id not in seen:
                        pending.append(func.id)
                elif (
                    isinstance(func, ast.Attribute)
                    and isinstance(func.value, ast.Name)
                    and func.value.id == "self"
                    and func.attr in functions
                    and func.attr not in seen
                ):
                    pending.append(func.attr)
            elif isinstance(child, ast.Name):
                if child.id in assigns and child.id not in skip_assigns:
                    segments.append(
                        ast.get_source_segment(source, assigns[child.id]) or ""
                    )
            elif isinstance(child, ast.ImportFrom) and child.module:
                module = child.module.split(".")[0] + ".py"
                if (APP / "tools" / module).is_file():
                    tool_names.add(module)
            elif isinstance(child, ast.Constant) and isinstance(child.value, str):
                if Path(child.value).suffix in (".py", ".cpp", ".h"):
                    tool_names.add(Path(child.value).name)
                elif child.value in _NATIVE_HELPERS:
                    tool_names.add(child.value + ".cpp")
    tools = [APP / "tools" / tool for tool in sorted(tool_names)]
    importer_modules = [HERE / module for module in spec["importer_modules"]]
    # Narrower-than-whole-file exclusions, so one edit invalidates only
    # sections it can affect:
    # - import_game.py itself (map_artifacts imports helpers from
    #   it): this module is hashed above as reachable method segments,
    #   never whole, or every tool literal in it joins every closure.
    # - extract_event_audio.py: named by the shared binary-fingerprint
    #   machinery for the FMOD library lookup, but only sections whose
    #   spec runs FMOD (events) execute it.
    # - below_zero_reference.py: shared helpers branch on it only for
    #   Below Zero; a Subnautica section never runs it (or the
    #   encyclopedia-prefab/recipe tools it imports).
    exclude = {"import_game.py"}
    if "fmod" not in spec["binaries"]:
        exclude.add("extract_event_audio.py")
    if identity != "below-zero":
        exclude.add("below_zero_reference.py")
    files, third_party = cache_key.code_closure(
        [*tools, *importer_modules],
        search_dirs=[APP / "tools", HERE],
        exclude=exclude,
    )
    return cache_key.payload_digest(
        {
            "imports": imports,
            "methods": sorted(segments),
            "files": [
                [path.name, cache_key.file_digest(path, use_memo=False)]
                for path in files
            ],
            "runtime": cache_key.runtime_identity(third_party),
        }
    )


class Importer:
    # Scratch locks held by this process, by lock-file path. One Atlas
    # process runs one importer per game job and serialises same-game
    # jobs itself; the OS lock below guards against a second Atlas
    # process (or standalone importer) sharing the same scratch, build
    # tree and dataset. Re-entering from this process (a second
    # Importer for the same scratch, profile proxies) reuses the held
    # lock instead of deadlocking against itself.
    _scratch_locks = {}
    _scratch_locks_guard = threading.Lock()

    @staticmethod
    def _release_scratch_lock(lock_path):
        with Importer._scratch_locks_guard:
            entry = Importer._scratch_locks.get(lock_path)
            if entry is None:
                return
            entry[1] -= 1
            if entry[1] <= 0:
                del Importer._scratch_locks[lock_path]
                entry[0].close()

    def close(self):
        """Release this importer's share of the scratch lock.

        The lock is refcounted per scratch path because profile
        proxies re-enter from the same process; the handle closes
        when the last importer for that scratch closes, so cleanup
        never meets a held lock file.
        """
        lock_path = getattr(self, "_scratch_lock_path", None)
        if lock_path is None:
            return
        self._scratch_lock_path = None
        finalizer = getattr(self, "_scratch_lock_finalizer", None)
        if finalizer is not None:
            finalizer.detach()
        Importer._release_scratch_lock(lock_path)

    # Stage name and log file are thread-local so independent stages can run
    # concurrently without interleaving progress or log relay state.
    @property
    def stage(self):
        local = self.__dict__.setdefault("_local", threading.local())
        return getattr(local, "stage", "initializing")

    @stage.setter
    def stage(self, value):
        local = self.__dict__.setdefault("_local", threading.local())
        local.stage = value

    def set_progress_sink(self, node_id, sink):
        local = self.__dict__.setdefault("_local", threading.local())
        local.node = node_id
        local.progress_sink = sink

    def clear_progress_sink(self):
        local = self.__dict__.setdefault("_local", threading.local())
        local.node = None
        local.progress_sink = None

    def report_progress(self, fraction, detail=None, phase=None):
        local = self.__dict__.setdefault("_local", threading.local())
        sink = getattr(local, "progress_sink", None)
        node_id = getattr(local, "node", None)
        if sink is not None and node_id is not None:
            sink(node_id, fraction, detail, phase)

    @property
    def log(self):
        local = self.__dict__.setdefault("_local", threading.local())
        scratch = self.__dict__.get("scratch")
        return getattr(
            local,
            "log",
            self.__dict__.get("_log")
            or (scratch / "import.log" if scratch is not None else None),
        )

    @log.setter
    def log(self, value):
        local = self.__dict__.setdefault("_local", threading.local())
        local.log = value
        scratch = self.__dict__.get("scratch")
        if scratch is not None and value == scratch / "import.log":
            self.__dict__["_log"] = value

    @property
    def build(self):
        # Parallel setup addons each generate into an isolated build tree;
        # the shared build holds shared evidence and caches. Scripts run
        # on orchestrator worker threads, so the shared tree must be
        # visible from every thread, not only the thread that happened
        # to construct the importer.
        local = self.__dict__.setdefault("_local", threading.local())
        scratch = self.__dict__.get("scratch")
        return getattr(
            local,
            "build",
            self.__dict__.get("_build")
            or (scratch / "build" if scratch is not None else None),
        )

    @build.setter
    def build(self, value):
        local = self.__dict__.setdefault("_local", threading.local())
        local.build = value
        scratch = self.__dict__.get("scratch")
        if scratch is not None and value == scratch / "build":
            self.__dict__["_build"] = value

    @property
    def profile(self):
        # Fail closed: an importer without a resolved game profile
        # must not quietly behave as Subnautica.
        try:
            return self.__dict__["_profile"]
        except KeyError:
            raise ValueError(
                "Importer game profile has not been resolved"
            ) from None

    @profile.setter
    def profile(self, value):
        self.__dict__["_profile"] = (
            profile_for_id(value) if isinstance(value, str) else value
        )

    @property
    def identity(self):
        return self.profile.id

    @identity.setter
    def identity(self, value):
        self.profile = value

    def __init__(self, args):
        self.args = args
        self.game, self.bundles = normalize_game(args.game)
        identity = game_id(self.game)
        expected = getattr(args, "game_id", None)
        if expected and expected != identity:
            raise ValueError(
                "The selected installation belongs to "
                + identity
                + ", not "
                + expected
                + ". Switch games at the top of Atlas."
            )
        self.identity = identity
        if not self.profile.scanner_terrain:
            # No Scanner Terrain meshes; the CLI default is mini2, so
            # force the full-terrain path instead of failing later
            # looking for world-mesh bundles that do not exist.
            args.terrain_source = "full"
        if self.profile.terrain_probe_subdir:
            helper = (
                getattr(args, "terrain_probe", None)
                or HERE / "TerrainProbe/published/TerrainProbe.dll"
            )
            if helper.parent.name != self.profile.terrain_probe_subdir:
                args.terrain_probe = (
                    helper.parent / self.profile.terrain_probe_subdir / "TerrainProbe.dll"
                )
        self.output = fs_ops.normalize_windows_path(fs_ops.normalize_windows_path(args.output).expanduser().resolve())
        existing = fs_ops.read(self.output, "manifest.json", {})
        if existing and legacy_profile(existing.get("game_id")).id != identity:
            raise ValueError(
                "Cannot replace another game's data. Choose the matching Atlas game profile."
            )
        if self.output == self.game or self.game in self.output.parents:
            raise ValueError("Generated data must be outside the game directory")
        fs_ops.ensure_dir(self.output.parent, parents=True, exist_ok=True)
        # Import work lives in the caller-provided scratch folder
        # (inside the Atlas root) when given, so a custom data
        # directory contains the work as well as the result. The
        # sibling default keeps standalone importer runs unchanged.
        scratch_arg = getattr(args, "scratch", None)
        self.scratch = (
            fs_ops.normalize_windows_path(fs_ops.normalize_windows_path(scratch_arg).expanduser().resolve())
            if scratch_arg
            else self.output.parent
            / (
                "map-import-work"
                if getattr(args, "map_profile", None)
                else self.output.name + ".import-work"
            )
        )
        fs_ops.ensure_dir(self.scratch, parents=True, exist_ok=True)
        # Fail fast if another process is importing into this scratch:
        # sections, caches, logs and the build tree are all shared
        # paths, so concurrent imports would interleave outputs (the
        # duplicate terrain tile key is one symptom) rather than fail
        # cleanly. The lock file sits beside the scratch folder, whose
        # contents cleanup prunes, and the OS releases it when this
        # process exits, so a crashed import never blocks its retry.
        # Different games have different scratch folders and still run
        # concurrently; shared tools are read-only during import and
        # tool setup itself is lock-guarded in bootstrap_tools.
        lock_path = self.scratch.with_name(self.scratch.name + ".lock")
        self._scratch_lock_path = lock_path
        with Importer._scratch_locks_guard:
            entry = Importer._scratch_locks.get(lock_path)
            if entry is None:
                entry = [fs_ops.acquire_exclusive_lock(lock_path), 0]
                Importer._scratch_locks[lock_path] = entry
            entry[1] += 1
        self._scratch_lock = entry[0]
        self._scratch_lock_finalizer = weakref.finalize(
            self, Importer._release_scratch_lock, lock_path
        )
        # Background deletion from a previous import may not have
        # finished before that process exited; sweep its trash and
        # any previous-dataset backups now, off the critical path.
        fs_ops.sweep_deferred(
            self.output.parent,
            logger=lambda message: emit(
                stage="Preparing Import", message=message, progress=None
            ),
        )
        fs_ops.sweep_deferred(
            self.scratch,
            logger=lambda message: emit(
                stage="Preparing Import", message=message, progress=None
            ),
        )
        # Game inputs grouped by reader (see _source_groups).  The
        # token carries no absolute path, so moving the install keeps
        # every cache.  Retained work is exactly the keyed caches, so
        # an input change no longer wipes the build tree: each section
        # and sub-cache fingerprint decides what it must rebuild.
        # Only a different game, or a pre-grouping token whose caches
        # were keyed without these inputs, starts cold.
        self.source_groups = _source_groups(self.game, self.bundles, identity)
        token = json.dumps(self.source_groups, sort_keys=True)
        self.source_token = token
        marker = self.scratch / "source-fingerprint.json"
        self.build = self.scratch / "build"
        previous = None
        if marker.exists():
            try:
                previous = json.loads(marker.read_text(encoding="utf-8-sig"))
            except (OSError, ValueError):
                previous = None
        if self.build.exists() and (
            not isinstance(previous, dict)
            or previous.get("identity") != identity
            or "managed" not in previous
        ):
            shutil.rmtree(self.build)
        marker.write_text(token, encoding="utf-8")
        fs_ops.ensure_dir(self.build, exist_ok=True)
        for name in ["data", "evidence", "work"]:
            fs_ops.ensure_dir(self.build / name, exist_ok=True)
        shutil.copytree(
            APP / "tools",
            self.build / "tools",
            dirs_exist_ok=True,
            ignore=shutil.ignore_patterns("__pycache__", "test_*"),
        )
        # Prune tools a previous Atlas version shipped but this one
        # removed: a stale extractor must not stay runnable.
        shipped = {
            path.relative_to(APP / "tools")
            for path in (APP / "tools").rglob("*")
            if path.is_file() and not path.name.startswith("test_")
        }
        for path in sorted((self.build / "tools").rglob("*"), reverse=True):
            relative = path.relative_to(self.build / "tools")
            if path.is_file() and relative not in shipped:
                path.unlink(missing_ok=True)
            elif path.is_dir() and "__pycache__" not in relative.parts:
                try:
                    path.rmdir()
                except OSError:
                    pass
        self.env = dict(
            fs_ops.normalize_env(dict(os.environ)),
            ATLAS_GAME_ROOT=str(self.game),
            ATLAS_BUNDLE_DIR=str(self.bundles),
            ATLAS_DOTNET=str(fs_ops.normalize_windows_path(args.dotnet)) if args.dotnet else "",
            ATLAS_CATALOG_CACHE=str(self.scratch / "addressables-catalog-cache.json"),
            ATLAS_MODEL_CACHE=str(self.build / "work/model-cache"),
            DOTNET_ROLL_FORWARD="Minor",
            PYTHONUNBUFFERED="1",
            PYTHONUTF8="1",
            PYTHONIOENCODING="utf-8",
        )
        self.log = self.scratch / "import.log"
        self.stage = "initializing"
        self.completed = 0
        self.total = 21
        self.rasterizers = {}



    def start_monitor(self):
        # Includes in-process copying, validation and cleanup, not just subprocesses.
        self.monitor_stop = threading.Event()

        def monitor():
            while not self.monitor_stop.wait(15):
                stage, message, changed = _activity
                if time.monotonic() - changed >= 14:
                    seconds = int(time.monotonic() - changed)
                    print(
                        json.dumps(
                            dict(
                                event="progress",
                                stage=stage,
                                message=f"{message} – still working ({seconds}s since the last update)",
                            )
                        ),
                        flush=True,
                    )

        self.monitor_thread = threading.Thread(target=monitor, daemon=True)
        self.monitor_thread.start()

    def stop_monitor(self):
        if getattr(self, "monitor_stop", None):
            self.monitor_stop.set()
            self.monitor_thread.join()

    def _abort_stack(self):
        """Abort events scoped to this thread's parallel groups.

        A failure inside one parallel_stages group aborts only that
        group's siblings (and nested groups inheriting the stack), never
        independent setup sections running on other threads. The old
        single instance-wide event was replaced by whichever group ran
        last, so a terrain failure either poisoned unrelated sections
        or was silently disconnected from its own siblings depending on
        thread timing. The user cancel file remains global.
        """
        local = self.__dict__.setdefault("_local", threading.local())
        return getattr(local, "abort_stack", ())

    def _set_abort_stack(self, stack):
        local = self.__dict__.setdefault("_local", threading.local())
        local.abort_stack = tuple(stack)

    def user_cancelled(self):
        cancel_file = getattr(getattr(self, "args", None), "cancel_file", None)
        return bool(cancel_file and cancel_file.exists())

    def cancelled(self):
        return bool(
            self.user_cancelled()
            or any(event.is_set() for event in self._abort_stack())
        )

    def check_cancel(self):
        if self.cancelled():
            raise ImportCancelled("Import cancelled; last complete dataset retained.")


    def verify_source_unchanged(self):
        """Fail loud if the game changed under a running import.

        Source groups are fingerprinted once at start; a Steam
        update/verify landing mid-import would otherwise mix
        generations across sections with no detection. Called
        before publish (orchestrator) and before schema reuse.
        """
        now = time.monotonic()
        if now - getattr(self, "_source_checked_at", 0) < 60:
            return
        self._source_checked_at = now
        current = _source_groups(self.game, self.bundles, self.identity)
        if current != self.source_groups:
            raise RuntimeError(
                "Game files changed during import; reimport to use one game version"
            )

    def _log_marker(self, message):
        """Elapsed-timestamped marker in the raw import.log, so the raw
        log can be lined up against the UI log and per-command durations
        read straight off it. Best effort: markers never fail an import."""
        try:
            with self.__dict__.setdefault("_log_lock", threading.Lock()):
                with self.log.open("a", encoding="utf8") as log:
                    elapsed = format_elapsed(time.monotonic() - _import_started)
                    log.write(f"[{elapsed}] {message}\n")
        except (OSError, AttributeError):
            pass

    def _set_env(self, name, value):
        """Set a child-process variable without racing a concurrent spawn.

        Parallel map branches spawn tools while the terrain branch records
        its small-caves helper; run() copies the mapping under the same
        lock, so Popen never iterates a dict another thread is resizing.
        """
        with self.__dict__.setdefault("_env_lock", threading.Lock()):
            self.env[name] = fs_ops.normalize_env({name: value})[name]

    # Give each extraction process its own process group so cancellation also stops its child tools.
    def run(self, command, *, label=None, cwd=None):
        # A direct helper (or the Python stage process itself) can die
        # during Windows DLL initialisation before doing any work.
        # Retry that narrow startup failure; ordinary tool failures,
        # cancellations and long-running crashes are never rerun here.
        for attempt in range(1, 5):
            try:
                return self._run_once(command, label=label, cwd=cwd)
            except RuntimeError as error:
                code = getattr(error, "child_returncode", None)
                elapsed = getattr(error, "child_elapsed", None)
                if (
                    attempt >= 4
                    or elapsed is None
                    or elapsed > 30
                    or not fs_ops.is_transient_child_failure(returncode=code)
                ):
                    raise
                self._log_marker(
                    f"{label or self.stage} died during Windows startup "
                    f"({fs_ops.format_child_status(code)}); retrying "
                    f"({attempt + 1}/4)"
                )
                emit(
                    stage=self.stage,
                    message=f"{label or self.stage} – retrying after Windows startup failure",
                    progress=None,
                )
                # AssetStudio exports write to a temporary -o tree;
                # never let a retry inherit a partial export.
                command_list = [str(v) for v in command]
                if "-o" in command_list:
                    destination = Path(command_list[command_list.index("-o") + 1])
                    if destination.is_dir():
                        for child in destination.iterdir():
                            if child.is_dir() and not child.is_symlink():
                                shutil.rmtree(child, ignore_errors=True)
                            else:
                                child.unlink(missing_ok=True)
                time.sleep((2 ** (attempt - 1)) + random.uniform(0, 0.5))
            except OSError as error:
                if attempt >= 4 or not fs_ops.is_transient_child_failure(error=error):
                    raise
                self._log_marker(
                    f"{label or self.stage} failed to start ({error}); "
                    f"retrying ({attempt + 1}/4)"
                )
                time.sleep((2 ** (attempt - 1)) + random.uniform(0, 0.5))

    def _run_once(self, command, *, label=None, cwd=None):
        self.check_cancel()
        command = fs_ops.normalize_command(command)
        for arg in command:
            if isinstance(arg, str) and (arg[1:3] in (":\\", ":/") or arg.startswith("\\\\")):
                fs_ops.validate_windows_handoff_path(arg)
        cwd = fs_ops.normalize_windows_path(cwd) if cwd else None
        started = time.monotonic()
        last_notice = started
        activity = label or self.stage
        emit(stage=self.stage, message="Starting " + activity, progress=None)
        # Per-child log: parallel children never share a relay or a
        # failure tail, so progress/failure attribution is exact.
        # Merged into import.log at exit under a lock.
        child_log_dir = self.scratch / "child-logs"
        child_log_dir.mkdir(parents=True, exist_ok=True)
        child_log_path = child_log_dir / f"{uuid.uuid4().hex}.log"
        try:
            inactivity_limit = float(
                os.environ.get("ATLAS_IMPORT_CHILD_INACTIVITY_SECONDS", "1800")
            )
        except ValueError:
            inactivity_limit = 1800.0
        if inactivity_limit <= 0:
            inactivity_limit = 1800.0
        last_output_at = started
        last_output_size = 0

        def merge_child_log():
            try:
                data = child_log_path.read_bytes()
            except OSError:
                return
            if not data:
                return
            with self.__dict__.setdefault("_log_lock", threading.Lock()):
                with self.log.open("ab") as shared:
                    shared.write(data)
            child_log_path.unlink(missing_ok=True)
        with child_log_path.open("a", encoding="utf8") as log:
            elapsed = format_elapsed(time.monotonic() - _import_started)
            log.write(
                f"\n[{elapsed}] COMMAND " + repr([str(v) for v in command]) + "\n"
            )
            log.flush()
            with self.__dict__.setdefault("_env_lock", threading.Lock()):
                environment = fs_ops.normalize_env(dict(self.env))
            kw = {
                "cwd": str(fs_ops.normalize_windows_path(cwd or self.build)),
                "env": environment,
                "stdout": log,
                "stderr": subprocess.STDOUT,
            }
            if os.name == "nt":
                kw["creationflags"] = (
                    subprocess.CREATE_NEW_PROCESS_GROUP | subprocess.CREATE_NO_WINDOW
                )
            else:
                kw["start_new_session"] = True
            progress_position = 0
            child_log_start = 0
            progress_buffer = ""
            process = fs_ops.popen_child([str(v) for v in command], **kw)

            def relay():
                nonlocal progress_position, progress_buffer, last_notice, activity
                nonlocal last_output_at, last_output_size
                try:
                    size = child_log_path.stat().st_size
                except OSError:
                    size = last_output_size
                if size != last_output_size:
                    last_output_size = size
                    last_output_at = time.monotonic()
                # Use the current operation's real completed/total counts. A coarse outer
                # step index is not a percentage of expensive work inside that operation.
                with child_log_path.open(encoding="utf8", errors="replace") as reader:
                    reader.seek(progress_position)
                    progress_buffer += reader.read()
                    progress_position = reader.tell()
                lines = progress_buffer.split("\n")
                progress_buffer = lines.pop()
                for line in lines:
                    clean = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", line)
                    try:
                        record = json.loads(clean)
                    except (ValueError, TypeError):
                        match = re.search(r"Exported \[(\d+)/(\d+)\]", clean)
                        if match and int(match[2]) > 0:
                            done, total = map(int, match.groups())
                            activity = f"Exporting Assets: {done:,} / {total:,}"
                            # AssetStudio exports are unscoped sub-operations:
                            # detail only, never whole-node or overall progress.
                            self.report_progress(
                                done / total, f"{done:,} / {total:,}"
                            )
                            emit(
                                stage=self.stage,
                                message=activity,
                                progress=None,
                            )
                            last_notice = time.monotonic()
                        continue
                    if not isinstance(record, dict):
                        continue
                    event = record.get("event", record.get("stage", ""))
                    done = record.get("completed", record.get("batch"))
                    total = record.get("total", record.get("batches"))
                    fraction = record.get("progress")
                    if (
                        isinstance(done, (int, float))
                        and isinstance(total, (int, float))
                        and total > 0
                    ):
                        fraction = done / total
                    if (
                        not isinstance(fraction, (int, float))
                        or not math.isfinite(fraction)
                        or not 0 <= fraction <= 1
                    ):
                        fraction = None
                    if (
                        isinstance(done, (int, float))
                        and isinstance(total, (int, float))
                        and total > 0
                    ):
                        # Only a declared phase count feeds the per-step
                        # bar. Generic completed/total records update the
                        # detail; Progress ignores undeclared phases.
                        phase = record.get("progress_phase") or event or record.get("stage")
                        self.report_progress(
                            done / total,
                            f"{int(done):,} / {int(total):,}",
                            phase if isinstance(phase, str) else None,
                        )
                    title = {
                        "model-batch": "Reading Model Bundles",
                        "texture-batch": "Reading Texture Bundles",
                        "prefab": "Importing Object Models",
                        "texture": "Importing Model Textures",
                        "base-planner-model": "Importing Base Models",
                        "base-planner-prefab": "Reading Builder Pieces",
                        "base-planner-assembly": "Assembling Base Pieces",
                        "base-planner-texture": "Writing Base Textures",
                        "base-planner-waiting": "Waiting for Other Sections",
                        "audio": "Rendering Event Audio",
                    }.get(event)
                    message = record.get("message") or record.get("status") or title
                    if not message and record.get("stage") == "full-terrain":
                        message = "Importing Full Terrain"
                    if not message:
                        continue
                    if (
                        isinstance(done, (int, float))
                        and isinstance(total, (int, float))
                        and total > 0
                    ):
                        message += f": {done:,} / {total:,}"
                    activity = message
                    last_notice = time.monotonic()
                    emit(
                        stage=self.stage,
                        message=message,
                        progress=None,
                    )
            def terminate():
                if os.name == "nt":
                    fs_ops.run_child(
                        ["taskkill", "/F", "/T", "/PID", str(process.pid)],
                        stdout=log,
                        stderr=log,
                    )
                else:
                    try:
                        os.killpg(process.pid, signal.SIGTERM)
                    except ProcessLookupError:
                        pass
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    if os.name == "nt":
                        process.kill()
                    else:
                        try:
                            os.killpg(process.pid, signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                    process.wait()

            while process.poll() is None:
                if time.monotonic() - last_output_at > inactivity_limit:
                    terminate()
                    merge_child_log()
                    raise RuntimeError(
                        f"{activity} produced no output for "
                        f"{int(inactivity_limit // 60)} minutes and was stopped; "
                        "reimport to retry"
                    )
                if self.cancelled():
                    terminate()
                    merge_child_log()
                    raise ImportCancelled(
                        "Import cancelled; last complete dataset retained."
                    )
                relay()
                if time.monotonic() - last_notice >= 15:
                    elapsed = int(time.monotonic() - started)
                    emit(
                        stage=self.stage,
                        message=f"{activity} – still running ({elapsed // 60}m {elapsed % 60:02d}s elapsed)",
                    )
                    last_notice = time.monotonic()
                time.sleep(0.15)
            relay()  # Fast final batches can finish between polling intervals.
            if process.returncode:
                self._log_marker(
                    f"FAILED {label or self.stage} "
                    f"(exit {process.returncode}) after "
                    f"{format_duration(time.monotonic() - started)}"
                )
                # Read this child's output range, not the shared log
                # tail: parallel sections can flood megabytes of
                # progress after this child's traceback, which used to
                # push the exception out of a fixed-size tail.
                with child_log_path.open("rb") as reader:
                    reader.seek(child_log_start)
                    tail = reader.read(16 * 1024 * 1024).decode(
                        "utf-8-sig", errors="replace"
                    )
                # Full output is already in import.log; the raised
                # message is the concise root cause for summaries.
                if (
                    "assembly architecture is not compatible" in tail
                    or "filename, directory name, or volume label syntax is incorrect" in tail
                    or fs_ops.is_transient_child_failure(returncode=process.returncode)
                ):
                    message = concise_failure_message(tail, label or self.stage)
                else:
                    message = f"{label or self.stage} failed (exit {process.returncode})"
                    detail = child_failure_detail(tail)
                    if detail and detail not in message:
                        message += f": {detail}"
                error = RuntimeError(message)
                error.child_returncode = process.returncode
                error.child_elapsed = time.monotonic() - started
                merge_child_log()
                raise error
        merge_child_log()
        duration = time.monotonic() - started
        self._log_marker(
            f"Finished {label or self.stage} in {format_duration(duration)}"
        )
        emit(
            stage=self.stage,
            message=f"Finished {label or self.stage} in {format_duration(duration)}",
            progress=None,
        )


    def step(self, name):
        self.stage = name
        self._log_marker(f"STAGE {name}")
        emit(stage=name, message=name, progress=None)
        with self.__dict__.setdefault("_step_lock", threading.Lock()):
            self.completed += 1

    def tool(self, name, *arguments, track=True):
        self.run([sys.executable, self.build / "tools" / name, *arguments], label=plain_tool_label(name))

    def bundle(self, prefix):
        matches = sorted(self.bundles.glob(prefix + "*.bundle"))
        if len(matches) != 1:
            raise ValueError(f"Expected one {prefix} bundle; found {len(matches)}")
        return matches[0]

    def export_cache(self):
        # Parallel branches may reach the shared cache first at the same
        # moment; two instances would each hold their own store lock and
        # could publish the same entry concurrently.
        with self.__dict__.setdefault("_export_cache_lock", threading.Lock()):
            cache = getattr(self, "_export_cache", None)
            if cache is not None:
                return cache
            from asset_export_cache import ExportCache

            cache = ExportCache(
                self.__dict__.get("_build", self.build)
                / "work/asset-export-cache",
                self.args.dotnet,
                self.args.assetstudio,
                self.game / "Managed",
                runner=lambda command: self.run(
                    command, label="Reading game assets"
                ),
                # The progress/cancel runner shares one log and stage;
                # batched chunks still collapse dozens of processes into one.
                workers=1,
                # Cache diagnostics (split failures, hit/miss summaries)
                # go through emit: importer stdout is a JSON protocol.
                logger=lambda message: emit(
                    stage=self.stage, message=message, progress=None
                ),
            )
            self._export_cache = cache
        return cache

    def asset(self, source, destination, *options, expect_nonempty=False):
        # Each call owns its export directory. Mixing retry outputs causes name
        # collisions and stale MonoScript/component files, even with a zero exit
        # code.  Identical exports (same source fingerprint and options) are
        # served from the shared cache instead of re-running AssetStudio --
        # the main bundle and resources.assets were previously exported about
        # nine times each per full import.  Materialisation hard-links,
        # so consumers unlink before rewriting an exported file.
        destination = fs_ops.normalize_windows_path(fs_ops.normalize_windows_path(destination).resolve())
        # Parallel setup addons generate in isolated build trees whose
        # reusable work caches are symlinks into the main build tree, so a
        # destination such as work/encyclopedia-textures resolves into the
        # main tree, not the isolated one. Accept a dedicated subdirectory
        # of either work root; anything else is still rejected.
        roots = {fs_ops.normalize_windows_path((self.build / "work").resolve())}
        main = self.__dict__.get("_build")
        if main is not None:
            roots.add(fs_ops.normalize_windows_path((main / "work").resolve()))
        if not any(root in destination.parents for root in roots):
            raise ValueError(
                "Asset Exports must use a dedicated import work subdirectory"
            )
        if destination.exists():
            shutil.rmtree(destination)
        cache = self.export_cache()
        stats = {}
        started = time.monotonic()
        cache.export(source, destination, options, stats=stats)
        if expect_nonempty and not any(
            path.is_file() for path in destination.rglob("*")
        ):
            # An empty export cached as success once masked a
            # filter that matched nothing across every reimport.
            # Callers whose export must produce files say so, and
            # the failure names the filter instead of surfacing
            # later as missing data.
            raise RuntimeError(
                f"Asset export of {source.name} produced no files "
                f"for options {' '.join(map(str, options))}; "
                "the export filter matched nothing"
            )
        was_cached = bool(stats.get("hit"))
        duration = time.monotonic() - started
        materialised = stats.get("materialised") or {}
        if materialised.get("copied"):
            emit(
                stage=self.stage,
                message=(
                    "Hardlink fallback copied "
                    f"{materialised['copied']:,} exported file(s), "
                    f"{materialised['copied_bytes']:,} bytes for "
                    + source.name
                ),
                progress=None,
            )
        if was_cached:
            emit(
                stage=self.stage,
                message=(
                    "Reusing cached export of "
                    + source.name
                    + f" (restored in {format_duration(duration)})"
                ),
                progress=None,
            )

    def native_helper(self, name):
        """A prebuilt native helper, never compiled during import.

        Packaged Atlas ships the helpers and bootstrap passes their
        folder; source builds publish them with
        `python3 distribution/republish_helpers.py`. A missing
        helper fails closed naming that step instead of invoking
        a compiler on the user's machine.
        """
        cached = getattr(self, "rasterizers", {}).get(name)
        if cached is not None and Path(cached).is_file():
            return Path(cached)
        suffix = ".exe" if os.name == "nt" else ""
        folder = getattr(self.args, "rasterizers", None)
        if folder:
            candidate = Path(folder) / (name + suffix)
            if candidate.is_file():
                resolved = fs_ops.normalize_windows_path(candidate.resolve())
                self.rasterizers[name] = resolved
                return resolved
        raise RuntimeError(
            f"Native helper {name} is missing. Atlas does not compile "
            "helpers during import: use a complete Atlas package, or "
            "from a source build run "
            "`python3 distribution/republish_helpers.py` and try again."
        )

    def copy_named(self, folder, name, target):
        candidates = list(folder.rglob(name))
        if len(candidates) != 1:
            raise ValueError(
                f"Expected one {name} export in {folder}; found {len(candidates)}"
            )
        fs_ops.ensure_dir(target.parent, parents=True, exist_ok=True)
        shutil.copy2(candidates[0], target)

    def schema_probe_path(self):
        """The one SchemaProbe location: explicit, else the published helper.

        There is deliberately no build-output fallback: bootstrap
        stale-checks the explicit/packaged/published helper against its
        source, and a helper in the project's build folder would
        bypass that check and could serve evidence in an older format.
        """
        explicit = getattr(getattr(self, "args", None), "schema_probe", None)
        return (
            fs_ops.normalize_windows_path(explicit)
            if explicit
            else HERE / "SchemaProbe/published/SchemaProbe.dll"
        )

    def schema(self, events=False, reference=False, types=None):
        lock = self.__dict__.setdefault("_schema_lock", threading.Lock())
        with lock:
            return self._schema_locked(events=events, reference=reference, types=types)

    def _schema_locked(self, events=False, reference=False, types=None):
        # Every SchemaProbe run rescans the whole assembly (enums, hierarchy,
        # IL grant scan, FMOD binding), so request the union of types once
        # and reuse the evidence for later stages in the same import.
        profile = self.profile
        requested = []
        if events:
            requested += [
                t
                for t in EVENT_TYPES.split(",")
                if t not in profile.schema_excluded_event_types
            ]
        if reference:
            requested += [
                t
                for t in REFERENCE_TYPES.split(",")
                if t not in profile.schema_excluded_reference_types
            ]
        if types:
            requested += types.split(",") if isinstance(types, str) else list(types)
        requested = list(dict.fromkeys(filter(None, requested)))
        evidence = self.build / "evidence"
        assembly = self.game / "Managed/Assembly-CSharp.dll"
        # Evidence depends on every Managed assembly the probe reads
        # and on the probe binary itself, not just Assembly-CSharp's
        # stat: a probe upgrade must not serve stale schema dumps.
        groups = getattr(self, "source_groups", None) or _source_groups(
            self.game, self.bundles, self.identity
        )
        fingerprint = cache_key.payload_digest(
            {
                "managed": groups.get("managed"),
                "schema_probe": self._binary_fingerprints(["schema_probe"]),
                "dotnet": cache_key.dotnet_identity(
                    getattr(getattr(self, "args", None), "dotnet", None)
                ),
            }
        )
        marker = evidence / "schema-types.json"
        done = []
        recorded_hashes = {}
        if marker.is_file():
            try:
                recorded = json.loads(marker.read_text(encoding="utf-8-sig"))
                if recorded.get("assembly") == fingerprint:
                    done = recorded.get("types", [])
                    recorded_hashes = recorded.get("hashes") or {}
            except (ValueError, OSError):
                done = []
        required = ["TechType.cs", "CraftData.cs", "fmod-binding.json"] + [
            "".join(c if c.isalnum() or c in "_." else "_" for c in name) + ".cs"
            for name in requested
        ]
        def evidence_hash(name):
            path = evidence / name
            return cache_key.file_digest(path, use_memo=False) if path.is_file() else None

        if set(requested) <= set(done) and all(
            recorded_hashes.get(name) is not None
            and recorded_hashes.get(name) == evidence_hash(name)
            for name in required
        ):
            emit(
                stage=self.stage,
                message="Reusing game schema evidence",
                progress=None,
            )
            return
        helper = self.schema_probe_path()
        if not helper.is_file():
            raise RuntimeError(
                "SchemaProbe.dll is missing. Use the release package or build importer/SchemaProbe with the documented release tooling."
            )
        union = list(dict.fromkeys([*done, *requested]))
        # Probe into staging, then swap files in: a partial run
        # never overwrites good evidence with truncated files.
        staging = evidence.with_name(f"evidence-staging-{uuid.uuid4().hex}")
        staging.mkdir(parents=True)
        try:
            self.run(
                [self.args.dotnet, helper, assembly, staging]
                + ([",".join(union)] if union else []),
                label="Reading game enum, recipe and story schemas",
            )
            missing = [name for name in required if not (staging / name).is_file()]
            if missing:
                raise RuntimeError(
                    "Game schema evidence is incomplete: " + ", ".join(missing)
                )
            fs_ops.ensure_dir(evidence, parents=True, exist_ok=True)
            for path in sorted(staging.iterdir()):
                if path.is_file():
                    os.replace(path, evidence / path.name)
        finally:
            shutil.rmtree(staging, ignore_errors=True)
        hashes = {name: evidence_hash(name) for name in required}
        temporary = marker.with_name(marker.name + f".tmp-{uuid.uuid4().hex}")
        temporary.write_text(
            json.dumps(
                {"assembly": fingerprint, "types": union, "hashes": hashes}
            )
            + "\n",
            encoding="utf-8",
        )
        os.replace(temporary, marker)

    def reference_main(self):
        if not self.profile.pointer_reference:
            return self.bundle("main.unity_")
        from below_zero_reference import stage_main

        return stage_main(self.game, self.build / "work/main-bundles")

    def select_pda(self, folder):
        if self.profile.pointer_reference:
            from below_zero_reference import select_current_pda

            select_current_pda(folder)
            return
        # The shared main dump uses assetName_pathID naming; alias the
        # single PDAData dump to the plain name PDA consumers read.
        # Materialised exports are hard-links into the cache entry,
        # so unlink before creating the alias name.
        folder = Path(folder)
        target = folder / "PDAData.txt"
        if target.is_file():
            return
        candidates = sorted(folder.glob("PDAData @*.txt"))
        if len(candidates) != 1:
            raise ValueError(
                f"Expected one PDAData dump in {folder}; found {len(candidates)}"
            )
        try:
            os.link(candidates[0], target)
        except OSError:
            shutil.copy2(candidates[0], target)

    def world_profile(self):
        if not self.profile.pointer_reference:
            return
        helper = self.schema_probe_path()
        scene = self.build / "work/world-scene-transforms.json"
        profile = self.build / "evidence/world-profile.json"
        self.run(
            [
                self.args.dotnet,
                helper,
                "--scene-transforms",
                self.args.assetstudio.parent / "AssetStudio.dll",
                scene,
                self.bundle("main.unity_"),
            ],
            label="Verifying selected terrain coordinates",
        )
        self.tool("extract_world_origin.py", "--scene", scene, "--output", profile)
        self._set_env("ATLAS_WORLD_PROFILE", str(profile.resolve()))

    def prepare_resources(self):
        # Union filters shared with the other resources.assets
        # consumers: TechData textAsset (recipes/field-guide/
        # encyclopedia-reference) and EntTechData monoBehaviour
        # (encyclopedia-reference) read only their named file, so one
        # cached export per type serves every consumer.
        resources = self.build / "work/resources"
        self.asset(
            self.game / "resources.assets",
            resources,
            "-m",
            "dump",
            "-t",
            "monoBehaviour",
            "--filter-by-name",
            "WorldEntityData,EntTechData",
            "-g",
            "none",
        )
        self.copy_named(
            resources,
            "WorldEntityData.txt",
            self.build / "evidence/WorldEntityData.txt",
        )
        # EntTechData is the game's prefab-stem TechType fallback;
        # identifiers and capabilities read it from evidence.
        self.copy_named(
            resources,
            "EntTechData.txt",
            self.build / "evidence/EntTechData.txt",
        )
        text = self.build / "work/inspection/textassets"
        self.asset(
            self.game / "resources.assets",
            text,
            "-t",
            "textAsset",
            "--filter-by-name",
            "EntityDistributions,TechData",
            "-g",
            "none",
        )
        self.copy_named(
            text,
            "EntityDistributions.txt",
            self.build / "evidence/textassets/EntityDistributions.txt",
        )


    def _binary_fingerprints(self, kinds):
        """Digests of the helper binaries a section runs.

        Memoised per importer: parallel sections fingerprint the same
        AssetStudio directory, and content-hashing it once per section
        would waste the time the cache saves.
        """
        with self.__dict__.setdefault("_binary_fp_lock", threading.Lock()):
            memo = self.__dict__.setdefault("_binary_fp", {})
            result = {}
            for kind in kinds:
                if kind not in memo:
                    memo[kind] = self._binary_fingerprint(kind)
                result[kind] = memo[kind]
            return result

    def _binary_fingerprint(self, kind):
        args = getattr(self, "args", None)
        if kind == "assetstudio":
            return cache_key.binary_digest(getattr(args, "assetstudio", None))
        if kind == "schema_probe":
            return cache_key.binary_digest(
                self.schema_probe_path()
            )
        if kind == "terrain_probe":
            return cache_key.binary_digest(
                getattr(args, "terrain_probe", None)
                or HERE / "TerrainProbe/published/TerrainProbe.dll"
            )
        if kind == "rasterizers":
            folder = getattr(args, "rasterizers", None)
            if folder:
                suffix = ".exe" if os.name == "nt" else ""
                return {
                    name: cache_key.file_digest(Path(folder) / (name + suffix))
                    for name in sorted(_NATIVE_HELPERS)
                }
            # No helper folder configured: helpers are never
            # compiled during import, so this is a missing-helper
            # fingerprint state, not a compiler identity.
            return {name: None for name in sorted(_NATIVE_HELPERS)}
        if kind == "fmod":
            try:
                from extract_event_audio import library

                found = library(getattr(self, "game", None))
            except Exception:  # noqa: BLE001 - unavailable is a fingerprint state
                return None
            return cache_key.stat_identity(found)
        return None

    def stage_code_digest(self, name, spec=None):
        """Memoised per-section code digest (see _stage_code_digest)."""
        spec = spec or _STAGE_SPECS[name]
        identity = getattr(self, "identity", "subnautica")
        with self.__dict__.setdefault("_code_fp_lock", threading.Lock()):
            memo = self.__dict__.setdefault("_stage_code_fp", {})
            key = (name, identity)
            if key not in memo:
                memo[key] = _stage_code_digest(name, spec, identity)
            return memo[key]

    def _stage_fingerprint(self, name, extra=None, entries=None):
        """Fingerprint one section: its code, binaries, catalogs, inputs.

        Unknown stage names fall back to every input group and binary,
        so a new cached stage is safe before it gets a spec entry.
        Upstream section outputs the stage joins against are hashed as
        they stand when the stage starts; in a full import the
        producing sections have already restored or rebuilt them.
        """
        spec = _STAGE_SPECS.get(
            name,
            {
                "methods": [],
                "inputs": [
                    "managed", "scene", "bundles", "catalog",
                    "world", "language", "audio",
                ],
                "binaries": [
                    "assetstudio", "schema_probe", "terrain_probe",
                    "rasterizers", "fmod",
                ],
                "catalogs": ["registry.json", "map-import-options.json"],
                "importer_modules": ["fs_ops.py"],
                "depends": [],
            },
        )
        code = self.stage_code_digest(name, spec)
        groups = getattr(self, "source_groups", None)
        if groups is None:
            game = getattr(self, "game", None)
            bundles = getattr(self, "bundles", None)
            if game is None or bundles is None:
                # Bare stand-in importer (unit tests, tooling): no game
                # inputs to key, code/binaries/catalogs still are.
                groups = {}
            else:
                profile = getattr(self, "profile", None)
                groups = _source_groups(
                    game, bundles, profile.id if profile else "subnautica"
                )
            self.source_groups = groups
        depends = {}
        for root, entry in spec["depends"]:
            base = self.build / "data" if root == "data" else self.output
            path = base / entry
            if not path.exists() and root == "data":
                path = self.output / entry
            depends[entry] = (
                cache_key.file_digest(path)
                if path.is_file()
                else cache_key.payload_digest(_entry_signature(path))
                if path.is_dir()
                else None
            )
        payload = {
            "stage": name,
            "spec": spec,
            "identity": self.identity,
            "code": code,
            "cache_key": cache_key.file_digest(APP / "tools/cache_key.py"),
            "binaries": self._binary_fingerprints(spec["binaries"]),
            "dotnet": cache_key.dotnet_identity(
                getattr(getattr(self, "args", None), "dotnet", None)
            ),
            "catalogs": {
                catalog: cache_key.file_digest(APP / "distribution" / catalog)
                for catalog in spec["catalogs"]
            },
            "inputs": {group: groups.get(group) for group in spec["inputs"]},
            "depends": depends,
            "entries": sorted(entries) if entries else None,
            "extra": extra or {},
        }
        return cache_key.payload_digest(payload)

    STAGE_LABELS = {
        "map": "Map",
        "encyclopedia": "Encyclopedia",
        "recipes": "Recipes",
        "events": "Events",
        "base-planner": "Base Planning",
        "encyclopedia-reference": "Object Reference",
        "planning": "Planning",
        "field-guide": "Food/Water, Garden and Resource Renewal",
    }


    def _terrain_probe_helper(self):
        helper = (
            getattr(self.args, "terrain_probe", None)
            or HERE / "TerrainProbe/published/TerrainProbe.dll"
        )
        if not helper.is_file():
            raise RuntimeError(
                "Terrain colours require the latest TerrainProbe.dll. Use the complete Atlas release package."
            )
        return helper

    def terrain_colour_materials(self):
        """Extract/restore the material palette into data/terrain-colours.

        Depends only on game inputs, not on the mesh being sampled, so
        map_data() and map profiles run it alongside terrain extraction;
        sampling (terrain_colours) still waits for the finished mesh.
        """
        self.step("Reading terrain colours and textures")
        self._terrain_probe_helper()
        output = self.build / "data/terrain-colours"
        if output.exists():
            shutil.rmtree(output)
        # Cache the palette across profiles and reimports and re-run only
        # the TerrainProbe sampling in terrain_colours() per mesh.
        materials = self.build / "work/terrain-colours-materials"
        fingerprint = self._stage_fingerprint("terrain-colours-materials")
        marker = materials / "fingerprint.json"
        cached = False
        if marker.is_file():
            try:
                cached = (
                    json.loads(marker.read_text(encoding="utf-8-sig")).get(
                        "fingerprint"
                    )
                    == fingerprint
                    and (materials / "files/index.json").is_file()
                )
            except (OSError, ValueError):
                cached = False
        if cached:
            started = time.monotonic()
            _link_entry(materials / "files", output, copy=True)
            duration = time.monotonic() - started
            emit(
                stage=self.stage,
                message=(
                    "Reusing cached terrain colour materials"
                    f" (restored in {format_duration(duration)})"
                ),
                progress=None,
            )
        else:
            self.tool(
                "extract_terrain_colours.py",
                "--game",
                self.game,
                "--output",
                output,
                "--work",
                self.build / "work/terrain-colours",
                "--assetstudio",
                self.args.assetstudio,
                "--dotnet",
                self.args.dotnet,
                "--schema-probe",
                self.schema_probe_path(),
            )
            staging = materials.parent / ("terrain-colours-materials.staging-" + uuid.uuid4().hex)
            try:
                fs_ops.ensure_dir(staging, parents=True)
                _link_entry(output, staging / "files")
                (staging / "fingerprint.json").write_text(
                    json.dumps({"fingerprint": fingerprint}) + "\n", encoding="utf-8"
                )
                if materials.exists():
                    shutil.rmtree(materials)
                fs_ops.replace_with_retry(staging, materials)
            finally:
                if staging.exists():
                    shutil.rmtree(staging)
        return output

    def terrain_colours(self, data, materials_ready=False, metadata=None):
        """Sample materials onto the existing mesh; never invoke a terrain mesher here.

        materials_ready means terrain_colour_materials() already ran
        (overlapped with terrain extraction); the palette in
        data/terrain-colours must not be deleted or re-extracted.
        metadata overrides data/metadata.json for sampling that overlaps
        the catalog branch rewriting it; TerrainProbe reads only the
        origin from it, which the snapshot preserves.
        """
        helper = self._terrain_probe_helper()
        output = (
            self.build / "data/terrain-colours"
            if materials_ready
            else self.terrain_colour_materials()
        )
        # A standalone section import has no tiled_mesh flag, but the
        # retained setup mesh is tiled and needs per-tile bindings.
        tiled = getattr(self.args, "tiled_mesh", False)
        if not tiled:
            try:
                tiled = bool(
                    json.loads(
                        (data / "mesh3d/index.json").read_text(encoding="utf-8-sig")
                    ).get("tiles")
                )
            except (OSError, ValueError, AttributeError):
                tiled = False
        self.run(
            [
                self.args.dotnet,
                helper,
                self.game,
                output,
                metadata or data / "metadata.json",
                *(
                    ["--materials-folder", data / "mesh3d"]
                    if tiled
                    else ["--materials", data / "mesh3d/terrain.bin"]
                ),
            ],
            label="Sampling existing terrain materials",
        )
        report = json.loads(
            (output / "material-sampling.json").read_text(encoding="utf-8-sig")
        )
        try:
            tile_reports = []
            sampling_index = output / "material-sampling-index.json"
            if sampling_index.is_file():
                tile_reports = [
                    tile["report"]
                    for tile in json.loads(
                        sampling_index.read_text(encoding="utf-8-sig")
                    ).get("tiles", [])
                ]
            emit(
                stage=self.stage,
                message=material_sampling_summary(report, tile_reports),
                progress=None,
            )
        except (OSError, ValueError, KeyError, TypeError):
            pass  # Summary only; never fail an import for its log line.
        document = json.loads((output / "index.json").read_text(encoding="utf-8-sig"))
        document.update(
            {
                key: report[key]
                for key in (
                    "vertex_count",
                    "index_count",
                    "geometry_signature",
                    "source_mesh_sha256",
                )
            }
        )
        (output / "index.json").write_text(
            json.dumps(document, indent=2) + "\n", encoding="utf-8"
        )


    def name_small_caves(self, folder, stage_root, identity):
        folder, stage_root = Path(folder), Path(stage_root)
        self.native_helper("build_small_caves")
        self._set_env("ATLAS_SMALL_CAVES_BINARY", str(self.rasterizers["build_small_caves"]))
        fake = stage_root / ("small-caves-" + identity)
        if fake.exists():
            shutil.rmtree(fake)
        for name in ("tools", "data", "work"):
            fs_ops.ensure_dir(fake / name, parents=True)
        # Copy the entrypoint's whole sibling-module closure, not a
        # hand-maintained list: build_small_caves gained an fs_utils
        # import during the Windows-path work and the old list left
        # the isolated child dying with ModuleNotFoundError.
        closure, _ = cache_key.code_closure(
            [self.build / "tools/build_small_caves.py"],
            search_dirs=[self.build / "tools"],
        )
        for source in sorted(closure):
            if source.suffix == ".py" and source.parent == self.build / "tools":
                shutil.copy2(source, fake / "tools" / source.name)
        for path in sorted(folder.iterdir()):
            if path.is_file():
                try:
                    os.link(path, fake / "data" / path.name)
                except OSError:
                    shutil.copy2(path, fake / "data" / path.name)
        self.run([sys.executable, fake / "tools/build_small_caves.py", "--metadata", folder / "metadata.json"], label="Naming Small Caves", cwd=fake)
        for name in ("small-cave-groups.bin", "small-cave-surface-groups.bin", "small-cave-surface-ceilings.bin"):
            source_file = fake / "data" / name
            if source_file.is_file():
                fs_ops.copy_file(source_file, folder / name)
        for name in ("slots.bin", "cave-batches.json"):
            (folder / name).unlink(missing_ok=True)

    def generate_source_group(self, source, grid_ids, mesh_ids, seed_dir,
                              stage_root, small_caves=True):
        """Generate every grid/mesh of one source from one triangle stream.

        Full Terrain feeds all outputs from one extract_full_terrain
        consumer set; Scanner Terrain exports the scanner meshes once and runs
        one rasterizer/view-builder consumer per output over the same
        manifest. Returns {(kind, id): staged folder}.
        """
        import map_artifacts

        seed_dir, stage_root = Path(seed_dir), Path(stage_root)
        fs_ops.ensure_dir(stage_root, parents=True, exist_ok=True)
        staged = {}
        for identity in grid_ids:
            folder = stage_root / ("grids-" + identity)
            fs_ops.ensure_dir(folder, parents=True)
            for name in map_artifacts.SEED_FILES:
                fs_ops.copy_file(seed_dir / name, folder / name)
            resize_world_grid(
                folder, map_artifacts.BY_ID[identity]["raster_resolution"]
            )
            staged[("grids", identity)] = folder
        for identity in mesh_ids:
            folder = stage_root / ("mesh-" + identity)
            fs_ops.ensure_dir(folder, parents=True)
            staged[("mesh", identity)] = folder
        # Cave batch tags shared by every grid consumer of this source.
        tags = stage_root / "terrain-cave-batches.tsv"
        names = ["islands", "surface", "jellyshroom", "lost-river", "ilz",
                 "lava-lakes"]
        records = json.loads(
            (seed_dir / "cave-batches.json").read_text(encoding="utf-8-sig")
        )
        tags.write_text(
            "".join(
                " ".join(map(str, [*r["batch"], names.index(r["layer"])])) + "\n"
                for r in records
                if r.get("layer") in names
            ),
            encoding="utf-8",
        )
        if source == "full":
            helper = (
                getattr(self.args, "terrain_probe", None)
                or HERE / "TerrainProbe/published/TerrainProbe.dll"
            )
            if not helper.is_file():
                raise RuntimeError(
                    "Full Terrain requires TerrainProbe.dll. Use the "
                    "latest complete Atlas release package, or publish "
                    "importer/TerrainProbe."
                )
            arguments = [
                "--game", self.game,
                "--helper", helper,
                "--dotnet", self.args.dotnet,
                "--metadata", seed_dir / "metadata.json",
                "--tags", tags,
                "--output", stage_root,
                "--work", self.build / "work/full-terrain",
                "--workers",
                str(getattr(self.args, "terrain_workers",
                            terrain_worker_default())),
            ]
            if grid_ids:
                arguments += [
                    "--depth-rasterizer", self.native_helper("raster_mesh_depth"),
                    "--cave-rasterizer",
                    self.native_helper("raster_cave_intervals"),
                ]
                for identity in grid_ids:
                    option = map_artifacts.BY_ID[identity]
                    arguments += [
                        "--grid-output",
                        f"{identity}:{option['raster_resolution']}:"
                        f"{staged[('grids', identity)]}",
                    ]
            if mesh_ids:
                arguments += ["--view-builder", self.native_helper("build_view_mesh")]
                for identity in mesh_ids:
                    option = map_artifacts.BY_ID[identity]
                    arguments += [
                        "--mesh-output",
                        f"{identity}:{option['cell_metres']}:"
                        f"{staged[('mesh', identity)]}",
                    ]
            self.tool("extract_full_terrain.py", *arguments)
        else:
            if not self.profile.scanner_terrain:
                raise ValueError(
                    "Scanner Terrain map imports are not available for "
                    f"{self.profile.label}; choose a Full Terrain map import."
                )
            folder = (
                self.build / "work"
                / ("terrain-meshes-" + uuid.uuid4().hex)
            )
            self.asset(
                self.bundle("main-discrete_assets_worldmeshes_"),
                folder, "-t", "mesh",
            )
            meshes = sorted(folder.rglob("Chunk-*.obj"))
            if not meshes:
                raise ValueError(
                    "Game did not contain expected Scanner Terrain terrain meshes"
                )
            manifest = stage_root / "terrain-mesh-list.txt"
            manifest.write_text(
                "\n".join(str(p.resolve()) for p in meshes) + "\n",
                encoding="utf-8",
            )
            commands = []
            for identity in mesh_ids:
                option = map_artifacts.BY_ID[identity]
                target = staged[("mesh", identity)]
                commands.append((
                    [
                        self.native_helper("build_view_mesh"),
                        manifest,
                        target / "mesh3d",
                        "8",
                        "--tiles", target / "mesh3d/tiles",
                        "--detail", str(option["cell_metres"]),
                    ],
                    "Preparing terrain mesh " + identity,
                ))
            for identity in grid_ids:
                option = map_artifacts.BY_ID[identity]
                for name in ("raster_mesh_depth", "raster_cave_intervals"):
                    commands.append((
                        [
                            self.native_helper(name),
                            manifest,
                            tags,
                            staged[("grids", identity)],
                            str(option["raster_resolution"]),
                        ],
                        f"Generating {name} {identity}",
                    ))
            stage, log, build = self.stage, self.log, self.build

            def run_command(command, label):
                self.stage, self.log, self.build = stage, log, build
                self.run(command, label=label)

            with concurrent.futures.ThreadPoolExecutor(
                max_workers=min(4, len(commands))
            ) as pool:
                futures = [
                    pool.submit(run_command, command, label)
                    for command, label in commands
                ]
                for future in concurrent.futures.as_completed(futures):
                    future.result()
            from map_artifacts import compress_tiles

            for identity in mesh_ids:
                compress_tiles(staged[("mesh", identity)] / "mesh3d")
        if grid_ids and small_caves:
            for identity in grid_ids:
                self.name_small_caves(staged[("grids", identity)], stage_root, identity)
        return staged

    def sample_mapping(self, identity, mesh_folder, palette_folder,
                       seed_dir, stage_root):
        """Sample material bindings for one mesh against the palette."""
        import map_artifacts

        if not map_artifacts.mapping_allowed(identity):
            raise ValueError(
                "Scanner Terrain texture mapping is disabled; "
                "existing mapping folders are retained"
            )

        mesh_folder = Path(mesh_folder)
        palette_folder = Path(palette_folder)
        stage_root = Path(stage_root)
        combined = stage_root / "combined"
        fs_ops.ensure_dir(combined, parents=True)
        map_artifacts._copy_tree_linked(
            mesh_folder / "mesh3d", combined / "mesh3d"
        )
        fs_ops.copy_file(
            Path(seed_dir) / "metadata.json", combined / "metadata.json"
        )
        # Sampling writes bindings beside the palette in
        # build/data/terrain-colours; reset that folder from the
        # palette artifact so bindings never inherit another mesh's.
        colours = self.build / "data/terrain-colours"
        if colours.exists():
            shutil.rmtree(colours)
        fs_ops.ensure_dir(colours, parents=True)
        for path in sorted(palette_folder.iterdir()):
            if path.is_file() and path.name != "artifact.json":
                fs_ops.copy_file(path, colours / path.name)
        previous_detail = getattr(self.args, "tiled_mesh", False)
        self.args.tiled_mesh = True
        try:
            self.terrain_colours(
                combined,
                materials_ready=True,
                metadata=Path(seed_dir) / "metadata.json",
            )
        finally:
            self.args.tiled_mesh = previous_detail
        map_artifacts._copy_tree_linked(colours, combined / "terrain-colours")
        validate_terrain_colours(combined)
        mapping_stage = stage_root / "mapping"
        _palette, mapping = map_artifacts._split_colours(
            colours, mapping_stage=mapping_stage
        )
        palette_doc = fs_ops.read(palette_folder, "index.json", {}) or {}
        if palette_doc.get("palette_fingerprint"):
            mapping["palette_fingerprint"] = palette_doc["palette_fingerprint"]
        if palette_doc.get("material_type_ids") is not None:
            mapping["material_type_ids"] = palette_doc["material_type_ids"]
        (mapping_stage / "index.json").write_text(
            json.dumps(mapping, indent=2) + "\n", encoding="utf-8"
        )
        return mapping_stage

    def _overlay_dump_stems(self):
        """Stems prepare_overlay_sites.py will dump to poi roots.

        Mirrors that script's root/target predicates over metadata, so
        prepare_object_capabilities can run beside it without exporting
        monoBehaviour-only duplicates of the --load-all poi dumps (the
        serial order skipped those stems because the poi dump already
        existed). Placeholder-discovered targets are PDA/databox paths,
        so any such stem that is also a metadata type is already in the
        target set; the two forced tablet stems are added explicitly.
        Keep the predicates in step with prepare_overlay_sites.py.
        """
        meta = json.loads(
            (self.build / "data/metadata.json").read_text(encoding="utf-8-sig")
        )
        pointer_reference = self.profile.pointer_reference
        stems = {"precursor_dgrabandonedbase_key", "precursorkey_orange"}
        for entity in meta["types"]:
            prefab = entity["prefab"]
            stem = Path(prefab).stem.lower()
            lower = prefab.lower()
            if (
                "/databoxes/" in lower
                or "/pdas/" in lower
                or "/abandonedbase pda/" in lower
                or "_pda" in stem
            ):
                stems.add(stem)
            if pointer_reference:
                if re.fullmatch(r"shipwreck[123]", stem) or stem.startswith(
                    ("base_researchbase_", "precursorsanctuary")
                ):
                    stems.add(stem)
            elif "/Environment/" in prefab and stem.startswith(
                (
                    "explorablewreck_",
                    "escapepod_",
                    "abandonedbase",
                    "deepgrandreefabandonedbase",
                )
            ):
                stems.add(stem)
        return stems

    def prepare_prefabs(self):
        """Overlay, capability, ion and drillable dumps concurrently.

        The branches write disjoint work roots and read only game files
        plus the decoded metadata. Capability preparation skips the
        stems the overlay branch will provide (see _overlay_dump_stems);
        prepare_stats re-runs it after augment_object_catalog so types
        augment adds, and any overlay stem that failed to materialise,
        still get their dump. The dedicated tablet export stays after
        the overlay branch: both can target the same poi-targets folder.
        """
        ion_augmentation = self.profile.ion_cube_augmentation

        def overlay():
            self.tool(
                "prepare_overlay_sites.py",
                self.game,
                "--assetstudio",
                self.args.assetstudio,
            )

        def capabilities():
            self.tool(
                "prepare_object_capabilities.py",
                self.game,
                "--assetstudio",
                self.args.assetstudio,
                "--skip-stems",
                ",".join(sorted(self._overlay_dump_stems())),
            )

        def ion():
            self.tool(
                "prepare_ion_cubes.py",
                self.game,
                "--assetstudio",
                self.args.assetstudio,
            )

        branches = [
            ("catalog-overlay", overlay),
            ("catalog-capabilities", capabilities),
            ("catalog-drillables", self._tech_drillables),
        ]
        if ion_augmentation:
            branches.append(("catalog-ion", ion))
        # Branches write disjoint roots: one branch's failure must not
        # abort its siblings' dumps, which later stages may still use.
        errors = self.parallel_stages(branches, collect_errors=True)
        if errors:
            raise next(errors[name] for name, _ in branches if name in errors)
        # Dedicated orange-tablet target.
        if ion_augmentation:
            target = self.bundle("precursor_dgrabandonedbase_key.prefab_")
            self.asset(
                target,
                self.build / "work/poi-targets/precursor_dgrabandonedbase_key",
                "-m",
                "dump",
                "--load-all",
                # Overlay/augment consumers read only these types.
                "-t",
                "transform,monoBehaviour",
                "-g",
                "none",
                "-f",
                "pathID",
                "--export-asset-list",
                "xml",
            )

    def _tech_drillables(self):
        """Drillable --load-all dumps for tech-info; idempotent per stem.

        Runs early beside the other catalog dumps from the decoded
        metadata, then again from prepare_stats after augment, where
        only stems augment added are exported.
        """
        meta = json.loads(
            (self.build / "data/metadata.json").read_text(encoding="utf-8-sig")
        )
        done = self.__dict__.setdefault("_drillable_stems", set())
        # Batched AssetStudio loads instead of one process per drillable.
        drill_jobs = {}
        for entity in meta["types"]:
            stem = Path(entity["prefab"]).stem.lower()
            if (
                not (
                    stem.startswith("drillable")
                    or "_drillable" in stem
                    or "/drillable/" in entity["prefab"].lower()
                )
                or stem in drill_jobs
                or stem in done
            ):
                continue
            bundle = next(self.bundles.glob(stem + ".prefab_*.bundle"), None)
            if bundle:
                drill_jobs[stem] = dict(
                    source=bundle,
                    destination=self.build / "work/tech-drillables" / stem,
                    options=[
                        "-m",
                        "dump",
                        "--load-all",
                        "-g",
                        "none",
                        "-f",
                        "pathID",
                        "--export-asset-list",
                        "xml",
                    ],
                    stem=stem,
                )
        if drill_jobs:
            self.export_cache().export_many(list(drill_jobs.values()))
            done.update(drill_jobs)

    def prepare_stats(self):
        # Second capability pass, after augment: exports only stems the
        # concurrent first pass skipped or augment added (existing dumps
        # are a stat scan), so it is not tracked as another script.
        self.tool(
            "prepare_object_capabilities.py",
            self.game,
            "--assetstudio",
            self.args.assetstudio,
            track=False,
        )
        # Consumers search every dump root themselves (poi, poi-targets,
        # capability, ion, in that precedence); copying the poi/ion
        # --load-all dumps into capability-prefabs just so they could be
        # found there cost a silent 25s Mac / 104s Windows of small-file
        # copying on the catalog critical path.
        bundles = {
            p.name.split(".prefab_")[0]: str(p)
            for p in self.bundles.glob("*.prefab_*.bundle")
        }
        (self.build / "work/tech-bundles.json").write_text(
            json.dumps(bundles), encoding="utf-8"
        )
        self._tech_drillables()


    def recipes(self, icons=True):
        self.step("Reading crafting recipes")
        folder = self.build / "work/recipe-techdata"
        self.asset(
            self.game / "resources.assets",
            folder,
            "-t",
            "textAsset",
            "--filter-by-name",
            "EntityDistributions,TechData",
            "-g",
            "none",
        )
        self.tool(
            "extract_recipes.py",
            "--tech-data",
            folder / "TechData.txt",
            "--enum",
            self.build / "evidence/TechType.cs",
            "--craft-data",
            self.build / "evidence/CraftData.cs",
            "--craft-tree",
            self.build / "evidence/CraftTree.cs",
            "--language",
            self.game / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json",
            "--output",
            self.build / "data/recipes.json",
        )
        if icons:
            self.icons()

    def icons(self):
        config = self.build / "work/media-tools.json"
        fs_ops.ensure_dir(config.parent, parents=True, exist_ok=True)
        config.write_text(
            json.dumps(
                dict(
                    dotnet=str(self.args.dotnet), assetstudio=str(self.args.assetstudio)
                )
            ),
            encoding="utf-8",
        )
        self.tool(
            "extract_crafting_icons.py",
            "--game",
            self.game,
            "--tool-config",
            config,
            "--recipes",
            self.build / "data/recipes.json",
            "--output",
            self.build / "data",
            "--work",
            self.build / "work/crafting-icons",
        )
        # The extractor writes the complete Items atlas index, not only craftable recipes.

    def targeted_story_prefab_scan(self, folder):
        """Dump targeted story prefab bundles beside the main dump."""
        selected = targeted_story_prefab_bundles(self.bundles)
        for bundle in selected:
            stem = bundle.name.split(".prefab_")[0]
            self.asset(
                bundle,
                folder / "prefab-scan" / stem,
                "-m",
                "dump",
                "-t",
                "monoBehaviour",
                "-g",
                "none",
                "-f",
                "assetName_pathID",
            )
        return len(selected)

    def events(self, audio=True):
        if audio and not getattr(self, "_audio_library_checked", False):
            self.tool("extract_event_audio.py", "--game", self.game, "--check-library")
            self._audio_library_checked = True
        self.step("Reading messages and story events")
        folder = self.build / "work/events-main"
        if self.profile.pointer_reference:
            main = self.reference_main()
            self.asset(
                main,
                folder,
                "-m",
                "dump",
                "-t",
                "monoBehaviour",
                "-g",
                "none",
                "-f",
                "assetName_pathID",
                "--export-asset-list",
                "xml",
            )
            helper = self.schema_probe_path()
            self.run(
                [
                    self.args.dotnet,
                    helper,
                    "--asset-references",
                    self.args.assetstudio.parent / "AssetStudio.dll",
                    folder / "source-links.json",
                    main,
                ],
                label="Resolving authored story references",
            )
            self.targeted_story_prefab_scan(folder)
            self.select_pda(folder)
            self.tool(
                "below_zero_reference.py",
                "--events-dump",
                folder,
                "--pda",
                folder / "PDAData.txt",
                "--language",
                self.game
                / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json",
                "--tech-enum",
                self.build / "evidence/TechType.cs",
                "--output",
                self.build / "data",
            )
            if audio:
                self.event_audio()
            return
        # Identical options to planning()'s main dump (union of both name
        # lists, assetName_pathID naming), so the export cache serves one
        # main-bundle dump to both stages instead of loading main twice.
        # extract_events resolves its files in either naming scheme.
        self.asset(
            self.bundle("main.unity_"),
            folder,
            "-m",
            "dump",
            "-t",
            "monoBehaviour",
            "--filter-by-name",
            MAIN_SCENE_DUMP_FILTER,
            "-g",
            "none",
            "-f",
            "assetName_pathID",
            "--export-asset-list",
            "xml",
        )
        self.targeted_story_prefab_scan(folder)
        self.tool(
            "extract_events.py",
            "--dump",
            folder,
            "--pda",
            folder / "PDAData.txt",
            "--language",
            self.game / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json",
            "--tech-enum",
            self.build / "evidence/TechType.cs",
            "--code",
            self.build / "evidence",
            "--output",
            self.build / "data",
        )
        if audio:
            self.event_audio()

    def event_audio(self):
        if not getattr(self, "_audio_library_checked", False):
            self.tool("extract_event_audio.py", "--game", self.game, "--check-library")
            self._audio_library_checked = True
        self.step("Reading event sounds and music from local game banks")
        audio = self.build / "work/event-audio-source"
        prefixes = list(self.profile.event_audio_bundles)
        # discover() in extract_event_audio.py only opens dumps of the named
        # component types below, plus emitter components whose "asset"
        # pointer it follows (FMOD_StudioEventEmitter, FMOD_CustomEmitter and
        # friends).  A MonoBehaviour's asset name is its script type, as the
        # planning()/encyclopedia() name filters already rely on, so the dump
        # pass can be name-filtered instead of dumping every component,
        # GameObject and Transform in each scene bundle (~20k dumps).
        # The Sunbeam bundles keep the full dump: VFXSunbeam's shoot-down
        # sounds are resolved by walking the effect prefab's
        # GameObject/Transform/component graph, and those two bundles are
        # small.  The raw pass stays unfiltered MonoBehaviour-only: FMODAsset
        # event paths and the emitter-header fallback are both
        # MonoBehaviour-class assets, FMODAsset names are not known to be
        # filterable, and GameObject/Transform raw bytes are never read.
        dump_filter = (
            "^(PDAData|PDADataV2|FMODGameParams|Incubator|"
            "IntroLifepodDirector|LaunchRocket|SubFire|CrashedShipExploder|"
            "VFXSunbeam|FMOD.*|.*[Ee]mitter.*)$"
        )
        for index, prefix in enumerate(prefixes):
            if index >= 6 and not any(self.bundles.glob(prefix + "*.bundle")):
                continue
            bundle = (
                self.reference_main()
                if prefix == "main.unity_"
                else self.bundle(prefix)
            )
            if prefix in (
                "sunbeameventlocalvolume.prefab_",
                "precursor_gun.prefab_",
            ):
                dump_options = (
                    "-t",
                    "monoBehaviour,gameObject,transform",
                )
            else:
                dump_options = (
                    "-t",
                    "monoBehaviour",
                    "--filter-by-name",
                    dump_filter,
                    "--filter-with-regex",
                )
            self.asset(
                bundle,
                audio / str(index) / "dump",
                "-m",
                "dump",
                "--load-all",
                *dump_options,
                "-f",
                "assetName_pathID",
                "-g",
                "none",
            )
            self.asset(
                bundle,
                audio / str(index) / "raw",
                "-m",
                "exportRaw",
                "--load-all",
                "-t",
                "monoBehaviour",
                "-f",
                "assetName_pathID",
                "-g",
                "none",
            )
        self.tool(
            "extract_event_audio.py",
            "--game",
            self.game,
            "--dump",
            audio,
            "--events",
            self.build / "data/events.json",
            "--output",
            self.build / "data",
            "--work",
            self.build / "work/event-audio",
            "--binding",
            self.build / "evidence/fmod-binding.json",
            "--code",
            self.build / "evidence",
        )


    def _encyclopedia_prefabs(self):
        """Game-only prefab statistics; publishable on their own.

        Base-planner and field-guide consume this file, so it must not
        be held hostage by the details join on the map: when terrain
        failed, prefab statistics had still generated successfully and
        were thrown away with the rest of the encyclopedia section.
        """
        self.step("Reading encyclopedia statistics and acquisition")
        self.schema(reference=True)
        main = self.reference_main()
        pda = self.build / "work/encyclopedia-reference-pda"
        self.asset(
            main,
            pda,
            "-m",
            "dump",
            "-t",
            "monoBehaviour",
            # Identical to the events/planning main dump, so one
            # cached export serves every PDAData consumer instead of
            # a separate PDA-only export of the same bundle.
            "--filter-by-name",
            MAIN_SCENE_DUMP_FILTER,
            "-g",
            "none",
            "-f",
            "assetName_pathID",
            "--export-asset-list",
            "xml",
        )
        self.select_pda(pda)
        ent = self.build / "work/encyclopedia-reference-enttech"
        self.asset(
            self.game / "resources.assets",
            ent,
            "-m",
            "dump",
            "-t",
            "monoBehaviour",
            "--filter-by-name",
            "WorldEntityData,EntTechData",
            "-g",
            "none",
        )
        td = self.build / "work/encyclopedia-reference-techdata"
        self.asset(
            self.game / "resources.assets",
            td,
            "-t",
            "textAsset",
            "--filter-by-name",
            "EntityDistributions,TechData",
            "-g",
            "none",
        )
        self.tool(
            "extract_encyclopedia_prefabs.py",
            "--game",
            self.game,
            "--enttech",
            ent / "EntTechData.txt",
            "--enum",
            self.build / "evidence/TechType.cs",
            "--assetstudio",
            self.args.assetstudio,
            "--schema-probe",
            self.schema_probe_path(),
            "--dotnet",
            self.args.dotnet,
            "--work",
            self.build / "work/encyclopedia-prefabs",
            "--output",
            self.build / "data",
            *(
                argument
                for family in (
                    "poi-prefabs",
                    "poi-targets",
                    "capability-prefabs",
                    "ion-prefabs",
                )
                for argument in ("--existing", self.build / "work" / family)
            ),
        )
        return pda, td


    def parallel_stages(self, stages, collect_errors=False):
        """Run independent (name, callable) stages concurrently.

        Each stage gets its own log file and thread-local stage name;
        emit() and script progress are lock-guarded. By default the
        first failure aborts the group's siblings through a group-scoped
        abort event on each worker's thread-local stack, so subprocess
        groups are killed and the previous dataset is retained, while
        independent sections on other threads are never poisoned.
        Nested groups inherit the calling thread's stack, so an outer
        failure still reaches inner workers and an inner failure aborts
        its outer siblings when it propagates. Workers inherit the
        calling thread's build tree (isolated addons) but not its
        log/stage.

        With ``collect_errors`` siblings are not aborted: every stage
        runs to its own outcome and a ``{name: error}`` dict is
        returned, letting the caller publish the successful branches
        and fail only the rest. A user cancel still raises
        ImportCancelled instead of returning collected errors, so
        cancelled work is never partially published.
        """
        if len(stages) == 1 and not collect_errors:
            stages[0][1]()
            return {}
        parent_stack = self._abort_stack()
        abort = threading.Event()
        build = self.build
        errors = {}
        errors_lock = threading.Lock()
        parent_local = self.__dict__.setdefault("_local", threading.local())
        parent_node = getattr(parent_local, "node", None)
        parent_sink = getattr(parent_local, "progress_sink", None)

        def worker(name, run):
            self.log = self.scratch / ("import-" + name + ".log")
            self.stage = name
            self.build = build
            local = self.__dict__.setdefault("_local", threading.local())
            local.node = parent_node
            local.progress_sink = parent_sink
            self._set_abort_stack(
                parent_stack if collect_errors else (*parent_stack, abort)
            )
            try:
                run()
            except BaseException as error:  # noqa: BLE001 - re-raised below
                with errors_lock:
                    errors[name] = error
                if not collect_errors:
                    abort.set()
            finally:
                self._set_abort_stack(())

        # Stages mostly wait on subprocesses, so thread count need not
        # track CPU count; cpu//2 serialised stages on small CI runners.
        workers = min(4, len(stages))
        with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
            futures = [pool.submit(worker, name, run) for name, run in stages]
            for future in futures:
                future.result()
        if collect_errors:
            if self.user_cancelled():
                raise ImportCancelled(
                    "Import cancelled; last complete dataset retained."
                )
            return errors
        if errors:
            # Siblings aborted by a failure raise ImportCancelled and can
            # append before the failing branch (notably an outer stage
            # watching a nested map branch); report the real failure, not
            # a cancellation nobody requested. A user cancel file keeps
            # the cancelled outcome (exit 2) even if a stage also failed.
            ordered = [errors[name] for name, _ in stages if name in errors]
            if self.user_cancelled():
                cancelled = [
                    error for error in ordered if isinstance(error, ImportCancelled)
                ]
                if cancelled:
                    raise cancelled[0]
            else:
                real = [
                    error
                    for error in ordered
                    if not isinstance(error, ImportCancelled)
                ]
                if real:
                    raise real[0]
            raise ordered[0]
        return {}


    def _world_decode(self):
        """Prerequisites shared by terrain and catalog: profile, resources,
        placements/slots/biomes/metadata, cave batches."""
        self.world_profile()
        self.step("Exporting world definitions")
        self.prepare_resources()
        self.step("Decoding placements and spawn slots")
        self.tool("extract_world.py", self.game)
        self.tool("extract_cave_batches.py", self.game)


    def spawn_area(self):
        self.step("Reading starting-position mask")
        self.asset(
            self.bundle("essentials.unity_"),
            self.build / "work/start-texture",
            "-t",
            "tex2d",
            "--filter-by-name",
            "RandomStart",
            "-g",
            "none",
        )
        candidates = sorted(
            (self.build / "work/start-texture").rglob("RandomStart.png")
        )
        if len(candidates) != 1:
            exported = sorted(
                path.relative_to(self.build / "work/start-texture").as_posix()
                for path in (self.build / "work/start-texture").rglob("*")
                if path.is_file()
            )
            raise RuntimeError(
                "Expected one RandomStart.png in the lifepod mask export; "
                f"found {len(candidates)}. Exported files: "
                + (", ".join(exported[:20]) or "none")
            )
        self.tool("extract_startmask.py", candidates[0])


    def _structure_data(self):
        # In an `all` import the map catalog is still in the build
        # tree, unpublished; reading the output would use a stale
        # world or fail cold. Prefer the in-job catalog.
        build_data = self.build / "data"
        if (build_data / "catalog.json").is_file() and (
            build_data / "metadata.json"
        ).is_file():
            return build_data
        return self.output

    def model_cache_path(self):
        return self.__dict__.get("_build", self.build) / "work/model-cache"

    def base_models(self):
        self.step("Importing placed Precursor and Degasi base models")
        self.tool(
            "extract_structure_models.py",
            "--game",
            self.game,
            "--data",
            self._structure_data(),
            "--output",
            self.build / "data/base-models",
            "--work",
            self.build / "work/base-models",
            "--assetstudio",
            self.args.assetstudio,
            "--dotnet",
            self.args.dotnet,
            "--schema-probe",
            self.schema_probe_path(),
            "--model-cache",
            self.model_cache_path(),
        )

    def object_models(self):
        self.step("Importing placed wreck, lifepod and static prop models")
        self.tool(
            "extract_structure_models.py",
            "--game",
            self.game,
            "--data",
            self._structure_data(),
            "--output",
            self.build / "data/object-models",
            "--work",
            self.build / "work/object-models",
            "--categories",
            "wreck,lifepod,prop",
            "--assetstudio",
            self.args.assetstudio,
            "--dotnet",
            self.args.dotnet,
            "--schema-probe",
            self.schema_probe_path(),
            "--model-cache",
            self.model_cache_path(),
        )

    def fragment_models(self):
        self.step("Importing fragment models and textures")
        self.schema()
        ent = self.build / "work/fragment-models-enttech"
        self.asset(
            self.game / "resources.assets",
            ent,
            "-m",
            "dump",
            "-t",
            "monoBehaviour",
            # Identical to the encyclopedia-reference/resources dump, so
            # one cached export serves every EntTechData consumer.
            "--filter-by-name",
            "WorldEntityData,EntTechData",
            "-g",
            "none",
        )
        # Seed planning/world context from the published flat view
        # when build data does not already hold fresher copies, then
        # rebuild the combined planning evidence from split files.
        for name in (
            "metadata.json",
            "catalog.json",
            "blueprint-rules.json",
            "scanner-rules.json",
            "temperature-rules.json",
            "fuel-power-rules.json",
        ):
            source = self.output / name
            target = self.build / "data" / name
            if source.is_file() and not target.is_file():
                fs_ops.copy_file(source, target)
        from lib.planning_context import combine_planning

        combine_planning(self.build / "data")
        self.tool(
            "extract_fragment_models.py",
            "--game",
            self.game,
            "--data",
            self.build / "data",
            "--output",
            self.build / "data/fragment-models",
            "--work",
            self.build / "work/fragment-models",
            "--enttech",
            ent / "EntTechData.txt",
            "--enum",
            self.build / "evidence/TechType.cs",
            "--assetstudio",
            self.args.assetstudio,
            "--dotnet",
            self.args.dotnet,
            "--schema-probe",
            self.schema_probe_path(),
            "--model-cache",
            self.model_cache_path(),
        )
        index = fs_ops.read(
            self.build / "data/fragment-models", "index.json", {}
        )
        warnings = index.get("provenance", {}).get("warnings", [])
        catalog_failed = not index.get("models") and any(
            isinstance(warning, str)
            and warning.startswith("Addressables catalog unavailable")
            for warning in warnings
        )
        # No Imported/Failed log semantics here: this stage has
        # only written build data, nothing is staged or published
        # yet. The orchestrator owns the terminal result; a
        # catalog failure is a real section failure, raised so it
        # is recorded once, after staging would have happened.
        if catalog_failed:
            raise RuntimeError(
                "Fragment Models Addressables catalog unavailable: "
                + "; ".join(warnings)[:4096]
            )

    def aurora_models(self):
        self.step("Importing intact and exploded Aurora models and textures")
        self.tool(
            "extract_aurora_models.py",
            "--game",
            self.game,
            "--output",
            self.build / "data/aurora-models",
            "--work",
            self.build / "work/aurora-models",
            "--assetstudio",
            self.args.assetstudio,
            "--dotnet",
            self.args.dotnet,
            "--schema-probe",
            self.schema_probe_path(),
            "--model-cache",
            self.model_cache_path(),
        )


def main(argv=None):
    """Legacy CLI modes were removed in format v2.

    Imports run through importer/orchestrator.py with a plan file;
    this module is the shared extraction library its scripts use.
    """
    print(
        "Use importer/orchestrator.py --plan-file PLAN.json; "
        "the legacy import modes were removed in dataset format v2.",
        file=sys.stderr,
    )
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
