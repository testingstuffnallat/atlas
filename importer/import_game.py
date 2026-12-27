#!/usr/bin/env python3
"""Build Atlas runtime data from the user's game, never from bundled game exports.

All game files are read-only. Scratch work and generated evidence remain private
under the output's sibling .import-work directory. Final datasets activate only
after validation; failed/cancelled imports retain the last complete dataset.
"""

from __future__ import annotations
import argparse, ast, copy, re, array, concurrent.futures, hashlib, json, math, os, shutil, signal, struct, subprocess, sys, time, uuid, threading, weakref
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import data_sections as sections
from terrain_cache import TerrainCache
from timing import Timing, format_duration, format_elapsed

HERE = Path(__file__).resolve().parent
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


def is_ignorable_metadata(name):
    return name.casefold() in IGNORABLE_METADATA_NAMES or name.startswith(
        ".atlas-write-check-"
    )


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


def required_files(profile):
    """Files a complete import of this game must produce.

    `profile` is required (a GameProfile or recorded id): a missing
    identity must never silently mean the original game.
    """
    if isinstance(profile, str):
        profile = profile_for_id(profile)
    return [name for name in REQUIRED_FILES if profile.requires_file(name)]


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


class PartialImport(Exception):
    """Some subparts of a section published; the rest failed.

    ``published``/``failed`` name catalog part keys, ``failed_options``
    names the user-facing import options to mark Failed Import (for
    example ``map-mesh``/``map-textures`` or ``event-entries``/``audio``
    when the section key itself is not an option), and ``errors`` maps
    each failed part to its root error. Successful subparts are already
    published when this is raised; failed subparts keep whatever was
    previously published.
    """

    def __init__(self, key, published, failed, errors, failed_options=()):
        self.key = key
        self.published = tuple(published)
        self.failed = tuple(failed)
        self.errors = dict(errors)
        self.failed_options = tuple(failed_options)
        detail = "; ".join(
            f"{part}: {self.errors[part]}" for part in self.failed if part in self.errors
        )
        published_text = (
            "published " + ", ".join(self.published)
            if self.published
            else "published nothing"
        )
        super().__init__(
            f"{key} partially failed ({published_text}; "
            f"failed {', '.join(self.failed)}): {detail}"
        )


_activity = ("Preparing import", "Preparing import", time.monotonic())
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


def game_id(root):
    return profile_for_game_root(root).id


# Accept the selected installation layout, then use one normalized root throughout extraction.
def normalize_game(selected: Path):
    selected = selected.expanduser().resolve()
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
    return game, bundles[0]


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


def validate_extraction_report(data):
    """Reject a world decode that dropped files, if its report is present.

    extract_world.py already fails the stage on any per-file error; this
    is the publish-side completeness gate for a report restored from the
    section cache or left by an older importer. A missing report is not
    an error here (addon publish trees do not carry it), because the
    stage exit code is the primary gate.
    """
    path = data / "extraction-report.json"
    if not path.is_file():
        return
    report = _read_json_capped(path, MAX_VALIDATOR_INDEX_BYTES, "extraction report")
    errors = report.get("errors") or []
    if errors:
        shown = "; ".join(f"{src}: {error}" for src, error in errors[:5])
        raise ValueError(
            f"World decode failed for {len(errors)} files; refusing to "
            f"publish a partial map. First failures: {shown}"
        )
    files = report.get("files")
    if isinstance(files, int):
        stats = report.get("stats") or {}
        decoded = sum(
            value
            for key, value in stats.items()
            if key.endswith("_ok") and isinstance(value, int)
        )
        if decoded != files:
            raise ValueError(
                f"World decode accounted for {decoded} of {files} files; "
                "refusing to publish a partial map"
            )


# Validate a staged cache before activation; partially generated data must never replace the live cache.
def validate_data(data: Path):
    metadata = sections.read(data, "metadata.json", {})
    required = required_files(legacy_profile(metadata.get("game_id")))
    missing = [name for name in required if not (data / name).is_file()]
    if missing:
        raise ValueError(
            "Import did not generate required files: " + ", ".join(missing)
        )
    validate_extraction_report(data)
    if (data / "mesh3d").exists():
        validate_view_mesh(data / "mesh3d")
    meta = _read_json_capped(data / "metadata.json", MAX_VALIDATOR_INDEX_BYTES, "metadata")
    n = meta["width"] * meta["height"]
    if meta["width"] not in (1024, 2048, 4096) or meta["height"] != meta["width"]:
        raise ValueError("Unsupported terrain dimensions")
    if (data / "biomes.bin").stat().st_size != n:
        raise ValueError("Incorrect biome-grid length")
    for name in [
        "depth-islands.bin",
        "depth-surface.bin",
        "depth-jellyshroom.bin",
        "depth-lost-river.bin",
        "depth-ilz.bin",
        "depth-lava-lakes.bin",
        "small-cave-surface-ceilings.bin",
    ]:
        if (data / name).stat().st_size != n * 4:
            raise ValueError("Incorrect terrain length: " + name)
    if (data / "objects.bin").stat().st_size % 20 or (
        data / "slots.bin"
    ).stat().st_size % 28:
        raise ValueError("Truncated object/slot records")
    if not (data / "objects.bin").stat().st_size or not (
        data / "slots.bin"
    ).stat().st_size:
        raise ValueError(
            "World decode produced no placed objects or slots; "
            "refusing to publish an empty map"
        )
    types = len(meta["types"])
    sources = len(meta["sources"])
    for x, y, z, entity, source in struct.iter_unpack(
        "<fffII",
        _read_capped(data / "objects.bin", MAX_VALIDATOR_BINARY_BYTES, "objects"),
    ):
        if (
            entity >= types
            or source >= sources
            or not all(math.isfinite(v) for v in [x, y, z])
        ):
            raise ValueError("Invalid object reference/position")
    for x, y, z, biome, mask, density, source in struct.iter_unpack(
        "<fffIIfI",
        _read_capped(data / "slots.bin", MAX_VALIDATOR_BINARY_BYTES, "slots"),
    ):
        if (
            source >= sources
            or not 0 < mask < 32
            or not all(math.isfinite(v) for v in [x, y, z, density])
        ):
            raise ValueError("Invalid slot reference/position")
    if any(
        v >= len(meta["biomes"])
        for v in _read_capped(data / "biomes.bin", n, "biome grid")
    ):
        raise ValueError("Invalid biome reference")
    for name in [
        name
        for name in ["lifepod-start-mask.bin", "mvb-placement-mask.bin"]
        if name in required
    ]:
        mask = _read_capped(data / name, 512 * 512, "placement mask")
        if len(mask) != 512 * 512 or any(v not in (0, 1) for v in mask):
            raise ValueError("Invalid placement mask: " + name)
    offsets = list(
        struct.unpack(
            "<" + str(n + 1) + "I",
            _read_capped(
                data / "cave-interval-offsets.bin",
                (n + 1) * 4,
                "cave interval offsets",
            ),
        )
    )
    pairs = _read_capped(
        data / "cave-intervals.bin", MAX_VALIDATOR_BINARY_BYTES, "cave intervals"
    )
    if (
        len(pairs) % 8
        or offsets[0] != 0
        or offsets[-1] != len(pairs) // 8
        or any(a > b for a, b in zip(offsets, offsets[1:]))
    ):
        raise ValueError("Invalid cave interval offsets")
    if any(
        not (math.isfinite(a) and math.isfinite(b) and a < b)
        for a, b in struct.iter_unpack("<ff", pairs)
    ):
        raise ValueError("Invalid cave floor/ceiling interval")
    if (data / "small-cave-groups.bin").stat().st_size != len(pairs) // 8 or (
        data / "small-cave-surface-groups.bin"
    ).stat().st_size != n:
        raise ValueError("Invalid small cave groups")
    for name in ["small-cave-groups.bin", "small-cave-surface-groups.bin"]:
        if any(
            v > 15
            for v in _read_capped(data / name, MAX_VALIDATOR_BINARY_BYTES, "small cave groups")
        ):
            raise ValueError("Unknown small cave group")
    for name in required:
        if name.endswith(".json"):
            _read_json_capped(data / name, MAX_VALIDATOR_JSON_BYTES, name)
    for table in [
        "catalog.json",
        "object-capabilities.json",
        "entity-identifiers.json",
    ]:
        if set(_read_json_capped(data / table, MAX_VALIDATOR_JSON_BYTES, table)) != {
            e["id"] for e in meta["types"]
        }:
            raise ValueError("Incomplete entity table: " + table)
    return {
        "types": types,
        "placements": (data / "objects.bin").stat().st_size // 20,
        "slots": (data / "slots.bin").stat().st_size // 28,
    }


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


def validate_reference_data(data):
    """Validate optional reference/media joins before activating a completed import."""
    path = data / "encyclopedia-details.json"
    if not path.is_file():
        return
    doc = _read_json_capped(path, MAX_VALIDATOR_JSON_BYTES, "encyclopedia details")
    if doc.get("schema_version") != 1 or not isinstance(doc.get("entries"), dict):
        raise ValueError("Invalid encyclopedia details format")


def validate_fragment_models(data, check_provenance=True):
    """Validate fragment index/mesh/sidecar integrity and provenance.

    A retained fragment dataset whose planning/metadata/catalog
    inputs have since changed is stale: fail the publish with a
    reimport instruction instead of silently keeping old unlocks
    and variants. Datasets without provenance (older imports) are
    checked for integrity only.
    """
    folder = data / "fragment-models"
    index_path = folder / "index.json"
    if not index_path.is_file():
        return
    doc = _read_json_capped(index_path, MAX_VALIDATOR_INDEX_BYTES, "fragment model index")
    if (
        not isinstance(doc, dict)
        or doc.get("schema_version") != 1
        or not isinstance(doc.get("models"), list)
        or (
            not doc["models"]
            and not (
                isinstance(doc.get("omitted"), list)
                and doc["omitted"]
                and isinstance(doc.get("provenance"), dict)
                and any(
                    isinstance(warning, str)
                    and warning.startswith("Addressables catalog unavailable")
                    for warning in doc["provenance"].get("warnings", [])
                )
            )
        )
        or len(doc["models"]) > MAX_VALIDATOR_MODELS
        or not isinstance(doc.get("omitted"), list)
        or len(doc["omitted"]) > MAX_VALIDATOR_MODELS
    ):
        raise ValueError("Invalid fragment model index")
    seen = set()
    for model in doc["models"]:
        if not isinstance(model, dict):
            raise ValueError("Invalid fragment model record")
        mesh_name = model.get("mesh")
        if (
            not isinstance(mesh_name, str)
            or Path(mesh_name).name != mesh_name
            or mesh_name in seen
        ):
            raise ValueError("Invalid or duplicate fragment mesh name")
        seen.add(mesh_name)
        mesh = folder / mesh_name
        if not mesh.is_file() or mesh.is_symlink():
            raise ValueError("Missing fragment mesh " + mesh_name)
        with mesh.open("rb") as stream:
            raw = stream.read(40)
        if len(raw) < 40 or raw[:8] != b"ATLAS3D1":
            raise ValueError("Invalid fragment mesh " + mesh_name)
        vertices, indices = struct.unpack_from("<II", raw, 8)
        if (
            not vertices
            or not indices
            or indices % 3
            or mesh.stat().st_size != 40 + vertices * 24 + indices * 4
            or model.get("vertices") != vertices
            or model.get("triangles") != indices // 3
        ):
            raise ValueError("Fragment mesh does not match its index " + mesh_name)
        sidecar_path = folder / "textures" / (Path(mesh_name).stem + ".json")
        if not sidecar_path.is_file() or sidecar_path.is_symlink():
            raise ValueError("Missing fragment texture sidecar " + mesh_name)
        sidecar = _read_json_capped(
            sidecar_path, MAX_VALIDATOR_INDEX_BYTES, "fragment texture sidecar"
        )
        if not isinstance(sidecar, dict) or sidecar.get(
            "mesh_sha256"
        ) != _sha256_capped(mesh, MAX_VALIDATOR_BINARY_BYTES, "fragment mesh"):
            raise ValueError("Fragment textures do not match geometry " + mesh_name)
        uv_name = sidecar.get("uv_file")
        if not isinstance(uv_name, str) or Path(uv_name).name != uv_name:
            raise ValueError("Invalid fragment UV file " + mesh_name)
        uv_path = folder / "textures" / uv_name
        if not uv_path.is_file() or uv_path.stat().st_size != indices * 2 * 4:
            raise ValueError("Fragment UVs do not match geometry " + mesh_name)
    provenance = doc.get("provenance")
    inputs = provenance.get("inputs") if isinstance(provenance, dict) else None
    if check_provenance and isinstance(inputs, dict):
        for name in ("planning.json", "metadata.json", "catalog.json"):
            expected = inputs.get(name)
            if expected is None:
                continue
            path = data / name
            actual = (
                _sha256_capped(path, MAX_VALIDATOR_JSON_BYTES, name)
                if path.is_file() and not path.is_symlink()
                else None
            )
            if actual != expected:
                raise ValueError(
                    "Fragment models are stale because "
                    + name
                    + " changed; reimport Fragment Models with the "
                    "sections that produced it"
                )


def validate_base_planner(data):
    """Validate every independently owned planner model/media reference before swap."""
    doc = _read_json_capped(data / "base-planner.json", MAX_VALIDATOR_JSON_BYTES, "base planner catalog")
    if (
        doc.get("schema_version") != 1
        or not isinstance(doc.get("pieces"), list)
        or not doc.get("pieces")
        or len(doc["pieces"]) > MAX_VALIDATOR_MODELS
    ):
        raise ValueError("Invalid base-planner catalog")
    # Same contract as tools/base_planner_rules.validate_rules: empty
    # rules would silently zero every placement/power total.
    rules = doc.get("rules")
    integrity = rules.get("integrity") if isinstance(rules, dict) else None
    energy = rules.get("energy") if isinstance(rules, dict) else None
    if (
        not isinstance(rules, dict)
        or rules.get("schema_version") != 1
        or not isinstance(integrity, dict)
        or not integrity.get("cell")
        or not integrity.get("face")
        or not isinstance(energy, dict)
        or not energy
    ):
        raise ValueError(
            "Base planner rules are empty or incomplete; refusing to "
            "publish a catalog without placement/power rules"
        )
    checked = set()
    checked_images = set()

    def image(path):
        if path in checked_images:
            return
        if (
            not path.is_file()
            or path.is_symlink()
            or data.resolve() not in path.resolve().parents
        ):
            raise ValueError("Invalid base-planner texture path")
        if path.suffix.lower() != ".png" or path.stat().st_size > 128_000_000:
            raise ValueError("Invalid base-planner texture image")
        from PIL import Image

        try:
            with Image.open(path) as picture:
                if (
                    picture.format != "PNG"
                    or not 0 < picture.width <= 16384
                    or not 0 < picture.height <= 16384
                    or picture.width * picture.height > 64_000_000
                ):
                    raise ValueError("Planner texture dimensions exceed budget")
                picture.verify()
            with Image.open(path) as picture:
                picture.load()
        except (OSError, SyntaxError, Image.DecompressionBombError) as error:
            raise ValueError("Invalid base-planner texture image") from error
        checked_images.add(path)

    def appearance(model, indices):
        folder = data / "base-planner-models/textures"
        path = folder / (model.stem + ".json")
        if not path.exists():
            return  # Older untextured planner imports remain readable.
        if (
            path.is_symlink()
            or data.resolve() not in path.resolve().parents
            or path.stat().st_size > 300_000_000
        ):
            raise ValueError("Invalid base-planner texture descriptor")
        visual = _read_json_capped(path, 300_000_000, "base-planner texture descriptor")
        if not isinstance(visual, dict):
            raise ValueError("Invalid base-planner texture descriptor")
        if visual.get("mesh_sha256") != _sha256_capped(
            model, MAX_VALIDATOR_BINARY_BYTES, "base-planner model"
        ):
            raise ValueError("Planner textures do not match geometry")
        uv = visual.get("uv", [])
        if (
            not isinstance(uv, list)
            or len(uv) != indices
            or any(
                not isinstance(row, list)
                or len(row) != 2
                or any(
                    not isinstance(v, (int, float)) or not math.isfinite(v) for v in row
                )
                for row in uv
            )
        ):
            raise ValueError("Planner texture UVs do not match geometry")
        materials = visual.get("materials", [])
        batches = visual.get("batches", [])
        covered = 0
        if (
            not isinstance(materials, list)
            or not all(isinstance(m, dict) for m in materials)
            or not isinstance(batches, list)
        ):
            raise ValueError("Invalid planner materials")
        for batch in batches:
            if not isinstance(batch, dict):
                raise ValueError("Invalid planner material range")
            first, count, material = (
                batch.get(key) for key in ("start", "count", "material")
            )
            if (
                not all(isinstance(v, int) for v in (first, count, material))
                or first != covered
                or count <= 0
                or count % 3
                or not 0 <= material < len(materials)
            ):
                raise ValueError("Invalid planner material range")
            covered += count
        if covered != indices:
            raise ValueError("Incomplete planner material ranges")
        for material in materials:
            for key, size, default in [
                ("color", 4, [1] * 4),
                ("scale", 2, [1] * 2),
                ("offset", 2, [0] * 2),
            ]:
                value = material.get(key, default)
                if (
                    not isinstance(value, list)
                    or len(value) != size
                    or any(
                        not isinstance(v, (int, float)) or not math.isfinite(v)
                        for v in value
                    )
                ):
                    raise ValueError("Invalid planner material values")
            if (
                material.get("alpha_mode", 0) not in (0, 1, 2)
                or not isinstance(material.get("cutoff", 0.5), (int, float))
                or not math.isfinite(material.get("cutoff", 0.5))
            ):
                raise ValueError("Invalid planner transparency policy")
            if material.get("cull_mode", 0) not in (0, 1, 2):
                raise ValueError("Invalid planner material culling mode")
            name = material.get("texture")
            if name:
                if (
                    not isinstance(name, str)
                    or Path(name).name != name
                    or "/" in name
                    or "\\" in name
                ):
                    raise ValueError("Invalid base-planner texture path")
                image(folder / name)

    def references(value):
        if isinstance(value, dict):
            for key, child in value.items():
                if (
                    key
                    in (
                        "mesh",
                        "body_mesh",
                        "mesh_path",
                        "connection_mesh",
                        "foundation_mesh",
                        "opened_mesh",
                        "opening_cover_mesh",
                        "opening_connection_mesh",
                    )
                    and isinstance(child, str)
                    and child
                ):
                    yield child, "mesh"
                elif key in ("mesh_variants", "partition_meshes") and isinstance(
                    child, dict
                ):
                    for variant in child.values():
                        if isinstance(variant, str) and variant:
                            yield variant, "mesh"
                elif key == "icon" and isinstance(child, str) and child:
                    yield child, "icon"
                else:
                    yield from references(child)
        elif isinstance(value, list):
            for child in value:
                yield from references(child)

    for piece in doc["pieces"]:
        for name, kind in references(piece):
            if name in checked:
                continue
            checked.add(name)
            relative = Path(name)
            if (
                relative.is_absolute()
                or ".." in relative.parts
                or not name.startswith("base-planner-models/")
            ):
                raise ValueError("Invalid base-planner asset path")
            target = data / relative
            if (
                not target.is_file()
                or target.is_symlink()
                or data.resolve() not in target.resolve().parents
            ):
                raise ValueError("Missing base-planner asset: " + name)
            if kind == "mesh":
                raw = _read_capped(target, MAX_VALIDATOR_BINARY_BYTES, "base-planner model")
                if len(raw) < 40 or raw[:8] != b"ATLAS3D1":
                    raise ValueError("Invalid base-planner model")
                nv, ni, *bounds = struct.unpack_from("<II6f", raw, 8)
                if (
                    not 0 < nv <= 4000000
                    or not 0 < ni <= 12000000
                    or ni % 3
                    or len(raw) != 40 + nv * 24 + ni * 4
                ):
                    raise ValueError("Invalid base-planner geometry")
                if not all(math.isfinite(v) for v in bounds) or any(
                    bounds[i] > bounds[i + 3] for i in range(3)
                ):
                    raise ValueError("Invalid base-planner bounds")
                if any(
                    not math.isfinite(v[0])
                    for v in struct.iter_unpack("<f", raw[40 : 40 + nv * 24])
                ):
                    raise ValueError("Non-finite base-planner vertices")
                if any(
                    v[0] >= nv for v in struct.iter_unpack("<I", raw[40 + nv * 24 :])
                ):
                    raise ValueError("Invalid base-planner indices")
                appearance(target, ni)
            elif (
                target.suffix.lower() != ".png"
                or target.stat().st_size > 128_000_000
                or target.open("rb").read(8) != b"\x89PNG\r\n\x1a\n"
            ):
                raise ValueError("Invalid base-planner icon")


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


def _entry_has_content(path):
    """True when a stage output exists and is not an empty shell.

    A zero-byte file or a directory with no non-empty file is a
    dropped extraction, not a complete section: publishing it (or
    caching it) would present the section as imported while its
    records are missing.
    """
    path = Path(path)
    if path.is_file():
        return path.stat().st_size > 0
    if path.is_dir():
        return any(
            item.is_file() and item.stat().st_size > 0
            for item in path.rglob("*")
        )
    return False


def _link_entry(source, destination, copy=False):
    """Hardlink (copy fallback) a file or tree; destination must not exist."""
    if source.is_dir():
        sections.ensure_dir(destination, parents=True)
        for item in sorted(source.rglob("*")):
            target = destination / item.relative_to(source)
            if item.is_dir():
                sections.ensure_dir(target, parents=True, exist_ok=True)
            elif item.is_file():
                sections.ensure_dir(target.parent, parents=True, exist_ok=True)
                if copy:
                    shutil.copy2(item, target)
                else:
                    try:
                        os.link(item, target)
                    except OSError:
                        shutil.copy2(item, target)
    else:
        sections.ensure_dir(destination.parent, parents=True, exist_ok=True)
        if copy:
            shutil.copy2(source, destination)
        else:
            try:
                os.link(source, destination)
            except OSError:
                shutil.copy2(source, destination)


# Per-section cache recipe: the stage methods that produce the data,
# the game-input groups those methods actually read, the helper
# binaries they run, catalog files they consult, and the upstream
# section outputs they join against.  Tool files are not listed here:
# they are discovered from the stage methods' string literals and the
# tools' own import closure, so adding a tool to a stage keys it
# automatically.  Editing one tool invalidates only the sections whose
# closure contains it; upgrading a bundled binary invalidates only the
# sections that run it.
_STAGE_SPECS = {
    "map": {
        "methods": ["map_data"],
        "inputs": ["managed", "scene", "bundles", "catalog", "world", "language"],
        "binaries": ["assetstudio", "schema_probe", "terrain_probe", "rasterizers"],
        "catalogs": ["data-sections.json", "map-import-options.json"],
        "importer_modules": ["data_sections.py", "terrain_cache.py", "map_profiles.py", "map_artifacts.py"],
        "depends": [],
    },
    "terrain-colours-materials": {
        "methods": ["terrain_colour_materials"],
        "inputs": ["managed", "scene", "bundles", "catalog"],
        "binaries": ["assetstudio", "schema_probe", "terrain_probe"],
        "catalogs": [],
        "importer_modules": ["data_sections.py"],
        "depends": [],
    },
    "encyclopedia": {
        "methods": ["encyclopedia"],
        "inputs": ["managed", "scene", "bundles", "language"],
        "binaries": ["assetstudio", "schema_probe"],
        "catalogs": [],
        "importer_modules": ["data_sections.py"],
        "depends": [],
    },
    "recipes": {
        "methods": ["recipes"],
        "inputs": ["managed", "scene", "bundles", "catalog", "language"],
        "binaries": ["assetstudio", "schema_probe"],
        "catalogs": [],
        "importer_modules": ["data_sections.py"],
        "depends": [],
    },
    "events": {
        "methods": ["events"],
        "inputs": ["managed", "scene", "bundles", "language", "audio"],
        "binaries": ["assetstudio", "schema_probe", "fmod"],
        "catalogs": [],
        "importer_modules": ["data_sections.py"],
        "depends": [],
    },
    "base-planner": {
        "methods": ["base_planner"],
        "inputs": ["managed", "scene", "bundles", "catalog", "world", "language"],
        "binaries": ["assetstudio", "schema_probe"],
        "catalogs": [],
        # Reads the previously published dataset, not this import's
        # build tree, when run as part of a full import.
        "depends": [
            ("output", "encyclopedia-prefab-data.json"),
            ("output", "crafting-icons.json"),
            ("output", "events.json"),
        ],
        "importer_modules": ["data_sections.py"],
    },
    "encyclopedia-reference": {
        "methods": ["encyclopedia_reference"],
        "inputs": ["managed", "scene", "bundles", "catalog", "world"],
        "binaries": ["assetstudio", "schema_probe"],
        "catalogs": [],
        "importer_modules": ["data_sections.py"],
        "depends": [
            ("data", "encyclopedia.json"),
            ("data", "metadata.json"),
            ("data", "tech-info.json"),
            ("data", "recipes.json"),
            ("data", "events.json"),
            ("data", "overlay-sites.json"),
        ],
    },
    "planning": {
        "methods": ["planning"],
        "inputs": ["managed", "scene", "bundles", "language"],
        "binaries": ["assetstudio", "schema_probe"],
        "catalogs": [],
        "importer_modules": ["data_sections.py"],
        "depends": [("data", "overlay-sites.json"), ("data", "events.json")],
    },
    "field-guide": {
        "methods": ["field_guide"],
        "inputs": ["managed", "scene"],
        "binaries": ["assetstudio", "schema_probe"],
        "catalogs": [],
        "importer_modules": ["data_sections.py"],
        "depends": [
            ("data", "encyclopedia-prefab-data.json"),
            ("data", "planning.json"),
            ("data", "recipes.json"),
            ("data", "metadata.json"),
        ],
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
    # - import_game.py itself (map_profiles imports three helpers from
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

    @property
    def log(self):
        local = self.__dict__.setdefault("_local", threading.local())
        return getattr(local, "log", self.__dict__.get("_log"))

    @log.setter
    def log(self, value):
        local = self.__dict__.setdefault("_local", threading.local())
        local.log = value
        if threading.current_thread() is threading.main_thread():
            self.__dict__["_log"] = value

    @property
    def build(self):
        # Parallel setup addons each generate into an isolated build tree;
        # the main thread's build holds shared evidence and caches.
        local = self.__dict__.setdefault("_local", threading.local())
        return getattr(local, "build", self.__dict__.get("_build"))

    @build.setter
    def build(self, value):
        local = self.__dict__.setdefault("_local", threading.local())
        local.build = value
        if threading.current_thread() is threading.main_thread():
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
            # No Mini2 scanner meshes; the CLI default is mini2, so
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
        self.output = args.output.expanduser().resolve()
        existing = sections.read(self.output, "manifest.json", {})
        if existing and legacy_profile(existing.get("game_id")).id != identity:
            raise ValueError(
                "Cannot replace another game's data. Choose the matching Atlas game profile."
            )
        if self.output == self.game or self.game in self.output.parents:
            raise ValueError("Generated data must be outside the game directory")
        sections.ensure_dir(self.output.parent, parents=True, exist_ok=True)
        # Import work lives in the caller-provided scratch folder
        # (inside the Atlas root) when given, so a custom data
        # directory contains the work as well as the result. The
        # sibling default keeps standalone importer runs unchanged.
        scratch_arg = getattr(args, "scratch", None)
        self.scratch = (
            Path(scratch_arg).expanduser().resolve()
            if scratch_arg
            else self.output.parent
            / (
                "map-import-work"
                if getattr(args, "map_profile", None)
                else self.output.name + ".import-work"
            )
        )
        sections.ensure_dir(self.scratch, parents=True, exist_ok=True)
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
                entry = [sections.acquire_exclusive_lock(lock_path), 0]
                Importer._scratch_locks[lock_path] = entry
            entry[1] += 1
        self._scratch_lock = entry[0]
        self._scratch_lock_finalizer = weakref.finalize(
            self, Importer._release_scratch_lock, lock_path
        )
        # Background deletion from a previous import may not have
        # finished before that process exited; sweep its trash and
        # any previous-dataset backups now, off the critical path.
        sections.sweep_deferred(
            self.output.parent,
            logger=lambda message: emit(
                stage="Preparing import", message=message, progress=None
            ),
        )
        sections.sweep_deferred(
            self.scratch,
            logger=lambda message: emit(
                stage="Preparing import", message=message, progress=None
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
        sections.ensure_dir(self.build, exist_ok=True)
        for name in ["data", "evidence", "work"]:
            sections.ensure_dir(self.build / name, exist_ok=True)
        shutil.copytree(
            APP / "tools",
            self.build / "tools",
            dirs_exist_ok=True,
            ignore=shutil.ignore_patterns("__pycache__", "test_*"),
        )
        self.env = dict(
            os.environ,
            ATLAS_GAME_ROOT=str(self.game),
            ATLAS_BUNDLE_DIR=str(self.bundles),
            ATLAS_DOTNET=str(args.dotnet),
            ATLAS_CATALOG_CACHE=str(self.scratch / "addressables-catalog-cache.json"),
            DOTNET_ROLL_FORWARD="Major",
            PYTHONUNBUFFERED="1",
            PYTHONUTF8="1",
            PYTHONIOENCODING="utf-8",
        )
        self.log = self.scratch / "import.log"
        self.stage = "initializing"
        self.completed = 0
        self.total = 21
        self.rasterizers = {}
        from script_progress import ScriptProgress, plan

        self.script_progress = ScriptProgress(plan(args, self.profile), emit)
        self.timing = Timing()

    def _timing(self):
        timing = self.__dict__.get("timing")
        if timing is None:
            timing = self.timing = Timing()
        return timing

    def emit_timing_summary(self, status="complete"):
        for line in self._timing().summary_lines():
            emit(event="timing", stage="Import timing", message=line)
        self.emit_size_summary(status=status)

    def emit_size_summary(self, status="complete"):
        """Append exact published bytes/files/time to the full log.

        Measurement failure must never fail an otherwise complete
        import, so it is reported in the log and the import outcome
        remains whatever it already was.
        """
        try:
            import import_sizes

            context = self.__dict__.get("_size_context") or {}
            durations, cached = self._timing().stage_durations()
            # Cached sub-stages use display labels; expose the stable
            # keys the size report joins on as aliases.
            for key, label in self.STAGE_LABELS.items():
                if label in durations and key not in durations:
                    durations[key] = durations[label]
            report = import_sizes.build_report(
                self.output,
                self.profile,
                status=status,
                mode=context.get("mode", "import"),
                selected_options=context.get("selected_options", ()),
                selected_maps=context.get("selected_maps", ()),
                selected_textures=context.get("selected_textures", ()),
                durations=durations,
                total_seconds=self._timing().elapsed(),
            )
            report["cached_stages"] = sorted(
                name for name, was_cached in cached.items() if was_cached
            )
            for line in import_sizes.summary_lines(report):
                emit(event="timing", stage="Measured import sizes", message=line)
        except Exception as error:  # noqa: BLE001 - log-only evidence
            emit(
                event="timing",
                stage="Measured import sizes",
                message=f"Measured import sizes could not be recorded: {error}",
            )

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
                    self.script_progress.report()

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

    def _record_published(self, key, entries):
        """Remember what a section actually published in this run.

        Dependency joins consult this instead of treating a producer's
        partial failure as total: a dependent section fails only when a
        file it truly needs was not freshly published.
        """
        with self.__dict__.setdefault("_published_lock", threading.Lock()):
            published = self.__dict__.setdefault("_published_entries", {})
            published.setdefault(key, set()).update(entries)

    def _published_entries_for(self, key):
        with self.__dict__.setdefault("_published_lock", threading.Lock()):
            return set(self.__dict__.get("_published_entries", {}).get(key, ()))

    def _log_marker(self, message):
        """Elapsed-timestamped marker in the raw import.log, so the raw
        log can be lined up against the UI log and per-command durations
        read straight off it. Best effort: markers never fail an import."""
        try:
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
            self.env[name] = value

    # Give each extraction process its own process group so cancellation also stops its child tools.
    def run(self, command, *, label=None, cwd=None):
        self.check_cancel()
        started = time.monotonic()
        last_notice = started
        activity = label or self.stage
        emit(stage=self.stage, message="Starting " + activity, progress=None)
        with self.log.open("a", encoding="utf8") as log:
            elapsed = format_elapsed(time.monotonic() - _import_started)
            log.write(
                f"\n[{elapsed}] COMMAND " + repr([str(v) for v in command]) + "\n"
            )
            log.flush()
            with self.__dict__.setdefault("_env_lock", threading.Lock()):
                environment = dict(self.env)
            kw = {
                "cwd": str(cwd or self.build),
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
            progress_position = self.log.stat().st_size
            progress_buffer = ""
            process = subprocess.Popen([str(v) for v in command], **kw)

            def relay():
                nonlocal progress_position, progress_buffer, last_notice, activity
                # Use the current operation's real completed/total counts. A coarse outer
                # step index is not a percentage of expensive work inside that operation.
                with self.log.open(encoding="utf8", errors="replace") as reader:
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
                            activity = f"Exporting assets: {done:,} / {total:,}"
                            emit(
                                stage=self.stage,
                                message=activity,
                                progress=min(done / total, 0.99),
                            )
                            last_notice = time.monotonic()
                            if getattr(self, "script_progress", None):
                                self.script_progress.action(done / total)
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
                    title = {
                        "model-batch": "Reading model bundles",
                        "texture-batch": "Reading texture bundles",
                        "prefab": "Importing object models",
                        "texture": "Importing model textures",
                        "base-planner-model": "Importing base models",
                        "base-planner-prefab": "Reading builder pieces",
                        "base-planner-assembly": "Assembling base pieces",
                        "base-planner-texture": "Writing base textures",
                        "base-planner-waiting": "Waiting for other sections",
                        "audio": "Rendering event audio",
                    }.get(event)
                    message = record.get("message") or record.get("status") or title
                    if not message and record.get("stage") == "full-terrain":
                        message = "Importing full terrain"
                    if not message:
                        continue
                    if (
                        isinstance(done, (int, float))
                        and isinstance(total, (int, float))
                        and total > 0
                    ):
                        message += f": {done:,} / {total:,}"
                    detail = record.get(
                        "techtype", record.get("tech", record.get("piece"))
                    )
                    if detail:
                        message += ", " + str(detail)
                    activity = message
                    last_notice = time.monotonic()
                    emit(
                        stage=self.stage,
                        message=message,
                        progress=min(fraction, 0.99) if fraction is not None else None,
                    )
                    tracker = getattr(self, "script_progress", None)
                    if tracker:
                        explicit = record.get("script_fraction")
                        if isinstance(explicit, (int, float)) and math.isfinite(
                            explicit
                        ):
                            tracker.update(explicit, absolute=True)
                        else:
                            # Ordered multi-stage scripts restart their completed/total counter in
                            # each phase. Map them into disjoint intervals rather than locking the
                            # whole script at 100% after its first batch.
                            phases = {
                                "base-planner-model": (0.0, 0.3),
                                "base-planner-prefab": (0.3, 0.45),
                                "base-planner-assembly": (0.45, 0.8),
                                "base-planner-texture": (0.8, 0.95),
                            }
                            if event in phases and fraction is not None:
                                lo, hi = phases[event]
                                tracker.update(lo + (hi - lo) * fraction, absolute=True)
                            else:
                                tracker.update(fraction)
                        tracker.action(fraction)

            while process.poll() is None:
                if self.cancelled():
                    if os.name == "nt":
                        subprocess.run(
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
                    if getattr(self, "script_progress", None):
                        self.script_progress.report()
                time.sleep(0.15)
            relay()  # Fast final batches can finish between polling intervals.
            if process.returncode:
                self._timing().record(
                    "tool", label or self.stage, time.monotonic() - started
                )
                self._log_marker(
                    f"FAILED {label or self.stage} "
                    f"(exit {process.returncode}) after "
                    f"{format_duration(time.monotonic() - started)}"
                )
                tail = self.log.read_text(errors="replace", encoding="utf-8-sig")[
                    -5000:
                ]
                raise RuntimeError(
                    f"{label or self.stage} failed (exit {process.returncode}). See {self.log}\n"
                    + tail
                )
        duration = time.monotonic() - started
        self._timing().record("tool", label or self.stage, duration)
        self._log_marker(
            f"Finished {label or self.stage} in {format_duration(duration)}"
        )
        emit(
            stage=self.stage,
            message=f"Finished {label or self.stage} in {format_duration(duration)}",
            progress=1.0,
        )

    def finalising(self, message, fraction=None):
        """Report publication work separately from extraction script completion."""
        emit(stage="Finalising import", message=message, progress=fraction)
        if getattr(self, "script_progress", None) and fraction is not None:
            self.script_progress.finalise(fraction)

    def step(self, name):
        self.stage = name
        self._log_marker(f"STAGE {name}")
        emit(stage=name, message=name, progress=None)
        with self.__dict__.setdefault("_step_lock", threading.Lock()):
            self.completed += 1

    def tool(self, name, *arguments, track=True):
        tracker = (
            getattr(self, "script_progress", None)
            if track and "--check-library" not in arguments
            else None
        )
        if tracker:
            tracker.start(name)
        self.run([sys.executable, self.build / "tools" / name, *arguments], label=name)
        if tracker:
            tracker.finish()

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

    def asset(self, source, destination, *options):
        # Each call owns its export directory. Mixing retry outputs causes name
        # collisions and stale MonoScript/component files, even with a zero exit
        # code.  Identical exports (same source fingerprint and options) are
        # served from the shared cache instead of re-running AssetStudio --
        # the main bundle and resources.assets were previously exported about
        # nine times each per full import.  Materialisation hard-links,
        # so consumers unlink before rewriting an exported file.
        destination = destination.resolve()
        # Parallel setup addons generate in isolated build trees whose
        # reusable work caches are symlinks into the main build tree, so a
        # destination such as work/encyclopedia-textures resolves into the
        # main tree, not the isolated one. Accept a dedicated subdirectory
        # of either work root; anything else is still rejected.
        roots = {(self.build / "work").resolve()}
        main = self.__dict__.get("_build")
        if main is not None:
            roots.add((main / "work").resolve())
        if not any(root in destination.parents for root in roots):
            raise ValueError(
                "Asset exports must use a dedicated import work subdirectory"
            )
        if destination.exists():
            shutil.rmtree(destination)
        cache = self.export_cache()
        stats = {}
        started = time.monotonic()
        cache.export(source, destination, options, stats=stats)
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
        self._timing().record(
            "tool", "Asset export: " + source.name, duration, cached=was_cached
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

    def compile(self, name):
        # Multi-output generation asks for the same helper per output.
        cached = getattr(self, "rasterizers", {}).get(name)
        if cached is not None and Path(cached).is_file():
            return Path(cached)
        suffix = ".exe" if os.name == "nt" else ""
        if self.args.rasterizers:
            p = self.args.rasterizers / (name + suffix)
            if p.is_file():
                self.rasterizers[name] = p.resolve()
                return p.resolve()
        compiler = shutil.which("clang++") or shutil.which("g++") or shutil.which("c++")
        if not compiler:
            raise RuntimeError(
                "No packaged terrain rasterizers or C++17 compiler found. Install the platform C++ build tools or choose a rasterizer directory."
            )
        binary = self.build / "work" / (name + suffix)
        self.run(
            [
                compiler,
                "-O3",
                "-std=c++17",
                *([] if os.name == "nt" else ["-pthread"]),
                self.build / "tools" / (name + ".cpp"),
                "-o",
                binary,
            ],
            label="Preparing terrain processor " + name,
        )
        self.rasterizers[name] = binary
        return binary

    def copy_named(self, folder, name, target):
        candidates = list(folder.rglob(name))
        if len(candidates) != 1:
            raise ValueError(
                f"Expected one {name} export in {folder}; found {len(candidates)}"
            )
        sections.ensure_dir(target.parent, parents=True, exist_ok=True)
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
            Path(explicit)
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
        if marker.is_file():
            try:
                recorded = json.loads(marker.read_text(encoding="utf-8-sig"))
                if recorded.get("assembly") == fingerprint:
                    done = recorded.get("types", [])
            except (ValueError, OSError):
                done = []
        required = ["TechType.cs", "CraftData.cs", "fmod-binding.json"] + [
            "".join(c if c.isalnum() or c in "_." else "_" for c in name) + ".cs"
            for name in requested
        ]
        if set(requested) <= set(done) and all(
            (evidence / name).is_file() for name in required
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
        self.run(
            [self.args.dotnet, helper, assembly, evidence]
            + ([",".join(union)] if union else []),
            label="Reading game enum, recipe and story schemas",
        )
        sections.ensure_dir(evidence, parents=True, exist_ok=True)
        marker.write_text(
            json.dumps({"assembly": fingerprint, "types": union}) + "\n",
            encoding="utf-8",
        )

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

    def resize_world(self, width):
        # Only the categorical biome grid is resampled; terrain triangles are rasterized afresh.
        resize_world_grid(self.build / "data", width)

    def rasterize(self, mesh_only=False, metadata_snapshot=None):
        # One terrain generation per build tree. Parallel sections and
        # map profiles generate in isolated build trees and proceed
        # concurrently, but two generations sharing one tree would
        # clear and rewrite the same mesh3d, depth rasters and helper
        # binaries under each other; fail by name instead. Cross-
        # process sharing of the tree is excluded by the scratch lock.
        with Importer._scratch_locks_guard:
            locks = self.__dict__.setdefault("_terrain_generation_locks", {})
            lock = locks.setdefault(str(self.build.resolve()), threading.Lock())
        if not lock.acquire(blocking=False):
            raise RuntimeError(
                "Terrain generation is already running for this import "
                f"work folder ({self.build}); concurrent sections must "
                "use isolated build trees."
            )
        try:
            return self._rasterize(
                mesh_only=mesh_only, metadata_snapshot=metadata_snapshot
            )
        finally:
            lock.release()

    def _rasterize(self, mesh_only=False, metadata_snapshot=None):
        """Rasterize terrain, optionally from a frozen metadata snapshot.

        map_data() passes a snapshot taken after resizing the biome grid:
        the world-catalog branch then rewrites data/metadata.json (nested
        PDA/ion-cube types) while terrain runs, so every terrain reader
        (cache key, TerrainProbe origin, small-cave slot labels) must use
        the snapshot, never the live file, and the resize must not repeat
        concurrently with catalog readers. Standalone callers pass no
        snapshot and keep the original resize-then-read-live behaviour.
        """
        width = getattr(self.args, "terrain_resolution", 2048)
        if not mesh_only and metadata_snapshot is None:
            self.resize_world(width)
        # Unit fixtures without a selected source tree bypass persistent caching.
        cache = (
            TerrainCache(self, mesh_only, width, metadata=metadata_snapshot)
            if hasattr(self, "bundles")
            else None
        )
        restore_started = time.monotonic()
        if cache and cache.restore():
            duration = time.monotonic() - restore_started
            self._timing().record("tool", "Terrain cache restore", duration, cached=True)
            self.step(
                "Reusing validated terrain import"
                f" (restored in {format_duration(duration)})"
            )
            tracker = getattr(self, "script_progress", None)
            if tracker:
                if getattr(self.args, "terrain_source", "mini2") == "full":
                    tracker.finish("extract_full_terrain.py")
                if not mesh_only:
                    tracker.finish("build_small_caves.py")
            return
        # Generation owns mesh3d outright (overview plus any detail
        # tiles). Clear a retained partial mesh from a failed/cancelled
        # attempt, or tiles from an earlier tiled/detail choice, before
        # regenerating: the view builder rejects tile keys that already
        # exist in its output, and stale tiles beside a fresh index
        # would otherwise be published or cached as if current. The
        # full-terrain tool clears again for standalone retries.
        sections.clear_directory(self.build / "data/mesh3d")
        tags = self.build / "work/terrain-cave-batches.tsv"
        names = ["islands", "surface", "jellyshroom", "lost-river", "ilz", "lava-lakes"]
        records = json.loads(
            (self.build / "data/cave-batches.json").read_text(encoding="utf-8-sig")
        )
        tags.write_text(
            "".join(
                " ".join(map(str, [*r["batch"], names.index(r["layer"])])) + "\n"
                for r in records
                if r.get("layer") in names
            ),
            encoding="utf-8",
        )
        if getattr(self.args, "terrain_source", "mini2") == "full":
            helper = (
                getattr(self.args, "terrain_probe", None)
                or HERE / "TerrainProbe/published/TerrainProbe.dll"
            )
            if not helper.is_file():
                raise RuntimeError(
                    "Full-resolution terrain requires TerrainProbe.dll. Use the latest complete Atlas release package, or publish importer/TerrainProbe."
                )
            self.tool(
                "extract_full_terrain.py",
                "--game",
                self.game,
                "--helper",
                helper,
                "--dotnet",
                self.args.dotnet,
                "--metadata",
                metadata_snapshot or self.build / "data/metadata.json",
                "--tags",
                tags,
                "--output",
                self.build / "data",
                "--work",
                self.build / "work/full-terrain",
                "--resolution",
                str(width),
                "--workers",
                str(
                    getattr(self.args, "terrain_workers", terrain_worker_default())
                ),
                *(
                    []
                    if mesh_only
                    else [
                        "--depth-rasterizer",
                        self.compile("raster_mesh_depth"),
                        "--cave-rasterizer",
                        self.compile("raster_cave_intervals"),
                    ]
                ),
                "--view-builder",
                self.compile("build_view_mesh"),
                *(
                    ["--mesh-detail", str(self.args.mesh_detail)]
                    if getattr(self.args, "tiled_mesh", False)
                    else []
                ),
            )
        else:
            folder = self.build / "work/terrain-meshes"
            self.asset(
                self.bundle("main-discrete_assets_worldmeshes_"), folder, "-t", "mesh"
            )
            meshes = sorted(folder.rglob("Chunk-*.obj"))
            if not meshes:
                raise ValueError("Game did not contain expected Mini2 terrain meshes")
            manifest = self.build / "work/terrain-mesh-list.txt"
            manifest.write_text(
                "\n".join(str(p.resolve()) for p in meshes) + "\n", encoding="utf-8"
            )
            commands = [
                (
                    [
                        self.compile("build_view_mesh"),
                        manifest,
                        self.build / "data/mesh3d",
                        "8",
                        *(
                            [
                                "--tiles",
                                self.build / "data/mesh3d/tiles",
                                "--detail",
                                str(self.args.mesh_detail),
                            ]
                            if getattr(self.args, "tiled_mesh", False)
                            else []
                        ),
                    ],
                    "Preparing 3D terrain",
                )
            ]
            for name in (
                [] if mesh_only else ["raster_mesh_depth", "raster_cave_intervals"]
            ):
                commands.append(
                    (
                        [
                            self.compile(name),
                            manifest,
                            tags,
                            self.build / "data",
                            str(width),
                        ],
                        "Generating " + name,
                    )
                )
            # Independent readers share the immutable exported meshes; their outputs do not overlap.
            # Pool threads inherit this branch's stage/log/build: thread-local
            # state does not propagate, and the fallbacks would send progress
            # to the main log under the wrong stage (and build tree).
            stage, log, build = self.stage, self.log, self.build

            def run_command(command, label):
                self.stage, self.log, self.build = stage, log, build
                self.run(command, label=label)

            with concurrent.futures.ThreadPoolExecutor(
                max_workers=len(commands)
            ) as pool:
                futures = [
                    pool.submit(run_command, command, label)
                    for command, label in commands
                ]
                for future in concurrent.futures.as_completed(futures):
                    future.result()
        if getattr(self.args, "tiled_mesh", False):
            from map_profiles import compress_tiles

            compress_tiles(self.build / "data/mesh3d")
        if mesh_only:
            if cache:
                cache.store()
            return
        # Existing small-cave script can consume the packaged native helper without requiring a compiler.
        self.compile("build_small_caves")
        self._set_env(
            "ATLAS_SMALL_CAVES_BINARY", str(self.rasterizers["build_small_caves"])
        )
        self.tool(
            "build_small_caves.py",
            *(
                ["--metadata", metadata_snapshot]
                if metadata_snapshot is not None
                else []
            ),
        )
        if cache:
            cache.store()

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
            # Compiled from the .cpp/.h sources already in the code
            # closure; the compiler identity is the remaining input.
            compiler = shutil.which("clang++") or shutil.which("g++") or shutil.which("c++")
            return {"compiler": cache_key.stat_identity(compiler) if compiler else None}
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
                "catalogs": ["data-sections.json", "map-import-options.json"],
                "importer_modules": ["data_sections.py"],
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
        "recipes": "Crafting recipes",
        "events": "Events",
        "base-planner": "Base Planning",
        "encyclopedia-reference": "Encyclopedia reference",
        "planning": "Planning",
        "field-guide": "Field guide",
    }

    def cached_stage(self, name, run, extra=None, entries=None):
        label = self.STAGE_LABELS.get(name, name)
        emit(stage=name, message=f"Starting {label} stage", progress=None)
        started = time.monotonic()
        cached = False
        try:
            cached = bool(self._cached_stage(name, run, extra=extra, entries=entries))
        finally:
            duration = time.monotonic() - started
            self._timing().record("stage", label, duration, cached=cached)
            emit(
                stage=name,
                message=(
                    f"Finished {label} stage in {format_duration(duration)}"
                    + (" (cached, restored)" if cached else "")
                ),
                progress=None,
            )

    def _cached_stage(self, name, run, extra=None, entries=None):
        """Skip a stage whose inputs are unchanged since a previous import.

        Outputs are the top-level data entries the stage created or changed;
        they are hardlinked into work/section-cache (retained by cleanup)
        keyed by the section's own code, binaries, catalogs and actual
        inputs (see _STAGE_SPECS).  Any relevant change therefore
        re-runs the stage, and only that stage.  Restoring unlinks
        existing entries first so cached inodes are never written through.
        """
        fingerprint = self._stage_fingerprint(name, extra, entries=entries)
        cache = self.build / "work/section-cache" / name
        record = cache / "fingerprint.json"
        data = self.build / "data"
        miss_reason = "no cached section"
        if record.is_file():
            try:
                saved = json.loads(record.read_text(encoding="utf-8-sig"))
            except (OSError, ValueError):
                saved = {}
            saved_entries = saved.get("entries", {})
            if not isinstance(saved_entries, dict):
                saved_entries = {}
            # A cache record naming only some of the stage's entries
            # (or none) is not a hit: restoring the subset would mark
            # the section complete with the rest missing.
            complete_record = bool(saved_entries) and (
                entries is None or set(saved_entries) == set(entries)
            )
            if complete_record and saved.get("fingerprint") == fingerprint and all(
                (cache / "files" / entry).exists()
                and [list(part) for part in _entry_signature(cache / "files" / entry)]
                == signature
                for entry, signature in saved_entries.items()
            ):
                self.step("Reusing cached " + name + " data")
                for entry in saved_entries:
                    destination = data / entry
                    if destination.is_dir():
                        shutil.rmtree(destination)
                    elif destination.exists():
                        destination.unlink()
                    _link_entry(cache / "files" / entry, destination)
                return True
            miss_reason = "fingerprint or cached entries changed"
        emit(
            stage=name,
            message=f"Section cache miss ({miss_reason}): rebuilding {name}",
            progress=None,
        )
        before = (
            {
                entry.name: _entry_signature(entry)
                for entry in data.iterdir()
            }
            if entries is None and data.is_dir()
            else {}
        )
        if entries is not None:
            # Staged/published files may share inodes with data entries via
            # hardlinks; break links so in-place rewrites cannot corrupt the
            # live dataset or the section cache.
            for entry in entries:
                path = data / entry
                files = (
                    [p for p in path.rglob("*") if p.is_file()]
                    if path.is_dir()
                    else [path]
                    if path.is_file()
                    else []
                )
                for file in files:
                    if file.stat().st_nlink > 1:
                        staging = file.with_name(file.name + ".unlink-" + uuid.uuid4().hex)
                        shutil.copy2(file, staging)
                        staging.replace(file)
        run()
        if entries is not None:
            missing = [
                entry for entry in entries if not _entry_has_content(data / entry)
            ]
            if missing:
                raise ValueError(
                    name
                    + " stage did not generate "
                    + ", ".join(missing)
                    + "; refusing to cache or publish an incomplete section"
                )
            changed = list(entries)
        else:
            changed = [
                entry.name
                for entry in sorted(data.iterdir())
                if before.get(entry.name) != _entry_signature(entry)
                and _entry_has_content(entry)
            ]
            if not changed:
                raise ValueError(
                    name
                    + " stage generated no outputs; refusing to cache "
                    "or publish an incomplete section"
                )
        staging = cache.parent / (name + ".staging-" + uuid.uuid4().hex)
        try:
            sections.ensure_dir(staging / "files", parents=True)
            for entry in changed:
                _link_entry(data / entry, staging / "files" / entry)
            (staging / "fingerprint.json").write_text(
                json.dumps(
                    {
                        "fingerprint": fingerprint,
                        "entries": {
                            entry: _entry_signature(data / entry)
                            for entry in changed
                        },
                    }
                )
                + "\n",
                encoding="utf-8",
            )
            if cache.exists():
                shutil.rmtree(cache)
            staging.replace(cache)
        finally:
            if staging.exists():
                shutil.rmtree(staging)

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
            self._timing().record(
                "tool", "Terrain colours materials cache", duration, cached=True
            )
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
                sections.ensure_dir(staging, parents=True)
                _link_entry(output, staging / "files")
                (staging / "fingerprint.json").write_text(
                    json.dumps({"fingerprint": fingerprint}) + "\n", encoding="utf-8"
                )
                if materials.exists():
                    shutil.rmtree(materials)
                staging.replace(materials)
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

    def ensure_world_seed(self):
        """Auto-import the world section when artifact seed files are absent."""
        import map_artifacts

        if all(
            (self.output / name).is_file()
            for name in map_artifacts.SEED_FILES
        ):
            return
        keep = self.args.keep_work
        self.args.keep_work = True
        try:
            emit(
                stage="map-artifacts",
                message="Importing world data first: map artifacts need it",
                progress=None,
            )
            self.execute_addon("world")
        finally:
            self.args.keep_work = keep

    def generate_source_group(self, source, grid_ids, mesh_ids, seed_dir,
                              stage_root):
        """Generate every grid/mesh of one source from one triangle stream.

        Full Terrain feeds all outputs from one extract_full_terrain
        consumer set; Mini2 exports the scanner meshes once and runs
        one rasterizer/view-builder consumer per output over the same
        manifest. Returns {(kind, id): staged folder}.
        """
        import map_artifacts

        seed_dir, stage_root = Path(seed_dir), Path(stage_root)
        sections.ensure_dir(stage_root, parents=True, exist_ok=True)
        staged = {}
        for identity in grid_ids:
            folder = stage_root / ("grids-" + identity)
            sections.ensure_dir(folder, parents=True)
            for name in map_artifacts.SEED_FILES:
                sections.copy_file(seed_dir / name, folder / name)
            resize_world_grid(
                folder, map_artifacts.BY_ID[identity]["raster_resolution"]
            )
            staged[("grids", identity)] = folder
        for identity in mesh_ids:
            folder = stage_root / ("mesh-" + identity)
            sections.ensure_dir(folder, parents=True)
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
                    "--depth-rasterizer", self.compile("raster_mesh_depth"),
                    "--cave-rasterizer",
                    self.compile("raster_cave_intervals"),
                ]
                for identity in grid_ids:
                    option = map_artifacts.BY_ID[identity]
                    arguments += [
                        "--grid-output",
                        f"{identity}:{option['raster_resolution']}:"
                        f"{staged[('grids', identity)]}",
                    ]
            if mesh_ids:
                arguments += ["--view-builder", self.compile("build_view_mesh")]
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
                    "Mini2 Scanner map imports are not available for "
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
                    "Game did not contain expected Mini2 Scanner terrain meshes"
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
                        self.compile("build_view_mesh"),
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
                            self.compile(name),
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
            from map_profiles import compress_tiles

            for identity in mesh_ids:
                compress_tiles(staged[("mesh", identity)] / "mesh3d")
        # Small-cave naming per grid, through the existing script in a
        # staged tree shaped like the build tree it expects.
        if grid_ids:
            self.compile("build_small_caves")
            self._set_env(
                "ATLAS_SMALL_CAVES_BINARY",
                str(self.rasterizers["build_small_caves"]),
            )
            for identity in grid_ids:
                folder = staged[("grids", identity)]
                fake = stage_root / ("small-caves-" + identity)
                for name in ("tools", "data", "work"):
                    sections.ensure_dir(fake / name, parents=True)
                for name in (
                    "build_small_caves.py", "game_world.py",
                    "game_profile.py",
                ):
                    shutil.copy2(self.build / "tools" / name, fake / "tools" / name)
                for path in sorted(folder.iterdir()):
                    if path.is_file():
                        try:
                            os.link(path, fake / "data" / path.name)
                        except OSError:
                            shutil.copy2(path, fake / "data" / path.name)
                self.run(
                    [
                        sys.executable,
                        fake / "tools/build_small_caves.py",
                        "--metadata", folder / "metadata.json",
                    ],
                    label="Naming small caves " + identity,
                    cwd=fake,
                )
                for name in (
                    "small-cave-groups.bin",
                    "small-cave-surface-groups.bin",
                    "small-cave-surface-ceilings.bin",
                ):
                    source_file = fake / "data" / name
                    if source_file.is_file():
                        sections.copy_file(source_file, folder / name)
                # Seed files are inputs, not grid artifact contents.
                for name in ("slots.bin", "cave-batches.json"):
                    (folder / name).unlink(missing_ok=True)
        return staged

    def sample_mapping(self, identity, mesh_folder, palette_folder,
                       seed_dir, stage_root):
        """Sample material bindings for one mesh against the palette."""
        import map_artifacts

        mesh_folder = Path(mesh_folder)
        palette_folder = Path(palette_folder)
        stage_root = Path(stage_root)
        combined = stage_root / "combined"
        sections.ensure_dir(combined, parents=True)
        map_artifacts._copy_tree_linked(
            mesh_folder / "mesh3d", combined / "mesh3d"
        )
        sections.copy_file(
            Path(seed_dir) / "metadata.json", combined / "metadata.json"
        )
        # Sampling writes bindings beside the palette in
        # build/data/terrain-colours; reset that folder from the
        # palette artifact so bindings never inherit another mesh's.
        colours = self.build / "data/terrain-colours"
        if colours.exists():
            shutil.rmtree(colours)
        sections.ensure_dir(colours, parents=True)
        for path in sorted(palette_folder.iterdir()):
            if path.is_file() and path.name != "artifact.json":
                sections.copy_file(path, colours / path.name)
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
        palette_doc = sections.read(palette_folder, "index.json", {}) or {}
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
        self.parallel_stages(branches)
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

    def encyclopedia(self):
        self.step("Reading PDA encyclopedia and images")
        main = self.reference_main()
        self.asset(
            main,
            self.build / "work/encyclopedia-source",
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
        self.select_pda(self.build / "work/encyclopedia-source")
        self.asset(
            main,
            self.build / "work/encyclopedia-textures",
            "-t",
            "tex2d",
            "-f",
            "assetName_pathID",
            "-g",
            "none",
            "--export-asset-list",
            "xml",
        )
        if self.profile.pointer_reference:
            helper = self.schema_probe_path()
            self.run(
                [
                    self.args.dotnet,
                    helper,
                    "--asset-references",
                    self.args.assetstudio.parent / "AssetStudio.dll",
                    self.build / "work/encyclopedia-textures/source-links.json",
                    main,
                ],
                label="Resolving PDA image source files",
            )
        self.tool(
            "extract_encyclopedia.py",
            "--dump",
            self.build / "work/encyclopedia-source/PDAData.txt",
            "--textures",
            self.build / "work/encyclopedia-textures",
            "--language",
            self.game / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json",
            "--output",
            self.build / "data",
        )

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
        self._signal_ready("recipes.json")
        if icons:
            self.icons()

    def icons(self):
        config = self.build / "work/media-tools.json"
        sections.ensure_dir(config.parent, parents=True, exist_ok=True)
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
        self._signal_ready("crafting-icons.json", "crafting-icons")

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
        self._signal_ready("events.json")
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
        (self.build / "data/event-audio.json").write_text(
            json.dumps(
                sections.audio_index(sections.read(self.build / "data", "events.json"))
            )
            + "\n",
            encoding="utf-8",
        )

    def planning(self):
        self.step("Reading planning rules from the selected game")
        self.schema(types=PLANNING_TYPES)
        folder = self.build / "work/planning"
        for i, prefix in enumerate(("main.unity_", "essentials.unity_")):
            self.asset(
                self.reference_main() if i == 0 else self.bundle(prefix),
                folder / str(i),
                "-m",
                "dump",
                "-t",
                "monoBehaviour",
                # Union with events()' main dump; see there. The extra
                # goal names are absent or ignored in essentials/planning.
                "--filter-by-name",
                MAIN_SCENE_DUMP_FILTER,
                "-g",
                "none",
                "-f",
                "assetName_pathID",
                "--export-asset-list",
                "xml",
            )
            if i == 0:
                self.select_pda(folder / "0")
        self.asset(
            self.bundle("maproomfunctionality.prefab_"),
            folder / "2",
            "-m",
            "dump",
            "-t",
            "monoBehaviour",
            "--filter-by-name",
            "MapRoomFunctionality",
            "-g",
            "none",
            "-f",
            "assetName_pathID",
        )
        # Fuel item sizes come from the TechData text asset, the same
        # export field-guide uses, so the cached export is shared.
        techdata = self.build / "work/field-guide-techdata"
        self.asset(
            self.game / "resources.assets",
            techdata,
            "-t",
            "textAsset",
            "--filter-by-name",
            "EntityDistributions,TechData",
            "-g",
            "none",
        )
        # extract_planning reads overlay-sites (map) and events from its
        # context; the dumps above are game-only and start early.
        self._await_dependencies("planning")
        self.tool(
            "extract_planning.py",
            "--evidence",
            self.build / "evidence",
            "--dump",
            folder,
            "--language",
            self.game / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json",
            "--output",
            self.build / "data/planning.json",
            "--context",
            self.build / "data",
            "--context",
            self.output,
            "--tech-data",
            techdata / "TechData.txt",
        )
        self._signal_ready("planning.json")
        # Console commands come from handler methods in the game
        # assembly itself; SchemaProbe discovers and decompiles them,
        # extract_commands reads parameter types from that evidence.
        helper = self.schema_probe_path()
        if not helper.is_file():
            raise RuntimeError(
                "SchemaProbe.dll is missing. Use the release package or build importer/SchemaProbe with the documented release tooling."
            )
        # TeleportCommandData is a serialized ScriptableObject, not
        # code: its location names are the accepted biome/goto
        # values. Filtering by asset name missed it (the asset's
        # m_Name is not the script class name, and it is absent
        # from resources.assets), so filter by dump text, which
        # names the script class, across the main scene,
        # essentials and resources. Absence is fine: the extractor
        # then lists no values for those commands.
        teleport = self.build / "work/commands-teleport"
        for index, source in enumerate(
            (
                self.reference_main(),
                self.bundle("essentials.unity_"),
                self.game / "resources.assets",
            )
        ):
            self.asset(
                source,
                teleport / str(index),
                "-m",
                "dump",
                "-t",
                "monoBehaviour",
                "--filter-by-text",
                "TeleportCommandData",
                "-g",
                "none",
                "-f",
                "assetName_pathID",
            )
        evidence = self.build / "evidence/console-commands.json"
        self.run(
            [
                self.args.dotnet,
                helper,
                "--console-commands",
                self.game / "Managed/Assembly-CSharp.dll",
                evidence,
            ],
            label="Reading console commands",
        )
        self.tool(
            "extract_commands.py",
            "--evidence",
            evidence,
            "--output",
            self.build / "data/commands.json",
            "--teleport-data",
            folder / "0",
            "--teleport-data",
            folder / "1",
            "--teleport-data",
            teleport,
            "--addressables-catalog",
            next(
                (
                    self.game / "StreamingAssets/aa" / name
                    for name in ("catalog.json", "catalog.bin")
                    if (self.game / "StreamingAssets/aa" / name).is_file()
                ),
                self.game / "StreamingAssets/aa/catalog.json",
            ),
        )

    def field_guide(self):
        self.step("Reading food, crop growth and resource renewal rules")
        self.schema(types=FIELD_GUIDE_TYPES)
        # Harvest output identities connect picked food/seeds to their wild plants.
        techdata = self.build / "work/field-guide-techdata"
        self.asset(
            self.game / "resources.assets",
            techdata,
            "-t",
            "textAsset",
            "--filter-by-name",
            "EntityDistributions,TechData",
            "-g",
            "none",
        )
        # Field-guide reads encyclopedia prefab data, planning, recipes
        # and metadata types from its context; only the TechData export
        # above is game-only.
        self._await_dependencies("field-guide")
        self.tool(
            "extract_field_guide.py",
            "--context",
            self.build / "data",
            "--code",
            self.build / "evidence",
            "--tech-data",
            techdata / "TechData.txt",
            "--output",
            self.build / "data/field-guide.json",
        )

    def encyclopedia_reference(self):
        context = self._encyclopedia_prefabs()
        self._encyclopedia_details(context)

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
        self._signal_ready("encyclopedia-prefab-data.json")
        return pda, td

    def _encyclopedia_details(self, context):
        """Acquisition details; joins on map/crafting/events inputs."""
        pda, td = context
        # Prefab statistics are game-only; the details join reads
        # metadata/tech-info (map), recipes and events.
        self._await_dependencies("encyclopedia-details")
        self.tool(
            "extract_encyclopedia_details.py",
            "--encyclopedia",
            self.build / "data/encyclopedia.json",
            "--pda",
            pda / "PDAData.txt",
            "--enum",
            self.build / "evidence/TechType.cs",
            "--tech-data",
            td / "TechData.txt",
            "--prefab-data",
            self.build / "data/encyclopedia-prefab-data.json",
            "--code",
            self.build / "evidence",
            "--metadata",
            self.build / "data/metadata.json",
            "--tech-info",
            self.build / "data/tech-info.json",
            "--recipes",
            self.build / "data/recipes.json",
            "--events",
            self.build / "data/events.json",
            "--overlay-sites",
            self.build / "data/overlay-sites.json",
            "--output",
            self.build / "data/encyclopedia-details.json",
        )

    def world_features(self):
        self.tool(
            "extract_world_features.py",
            "--game",
            self.game,
            "--data",
            self.build / "data",
            "--work",
            self.build / "work/world-features",
            "--output",
            self.build / "data/world-features.json",
            "--assetstudio",
            self.args.assetstudio,
            "--dotnet",
            self.args.dotnet,
        )

    # Files re-seeded from the published dataset at each dependency
    # join, once the sections producing them have published. Generated
    # files of the waiting section itself are never overwritten.
    _JOIN_SEEDS = {
        "encyclopedia-details": (
            "metadata.json",
            "tech-info.json",
            "recipes.json",
            "events.json",
            "overlay-sites.json",
        ),
        "planning": ("overlay-sites.json", "events.json"),
        "field-guide": (
            "encyclopedia-prefab-data.json",
            "planning.json",
            "recipes.json",
            "metadata.json",
        ),
        "base-planner": (
            "encyclopedia-prefab-data.json",
            "crafting-icons.json",
            "crafting-icons",
            "manifest.json",
            "events.json",
        ),
        "fragment-models": ("metadata.json", "catalog.json", "planning.json"),
    }

    # Catalog prerequisites that must be present after a join. Other
    # join seeds are optional enrichment inputs whose tools already
    # degrade cleanly when the producing section was not selected.
    _JOIN_REQUIRED = {
        "field-guide": ("encyclopedia-prefab-data.json", "planning.json"),
        "fragment-models": ("metadata.json", "catalog.json"),
    }

    def _signal_ready(self, *names):
        """Mark generated files ready for file-level joins.

        Producers call this once a file is fully written in their
        build tree. Consumers joining on that file then seed from a
        snapshot taken here instead of waiting for the whole producer
        node (terrain, publish, unrelated subparts) to finish. The
        snapshot must outlive the producer: its isolated build tree
        is torn down when the node ends, which can be long before a
        consumer blocked on another join copies the file (planning
        signalled planning.json, published and tore down while
        field-guide still waited on encyclopedia prefab data, then
        field-guide copied from the deleted tree and failed).
        No-op outside the setup DAG.
        """
        local = self.__dict__.setdefault("_local", threading.local())
        node = getattr(local, "node", None)
        registry = self.__dict__.get("_ready_files")
        if node is None or registry is None:
            return
        events, sources, lock = registry
        with lock:
            for name in names:
                source = self.build / "data" / name
                snapshot = self.scratch / "ready-files" / node / name
                if source.is_dir():
                    if snapshot.exists():
                        shutil.rmtree(snapshot)
                    sections.ensure_dir(snapshot.parent, parents=True, exist_ok=True)

                    def link_or_copy(src, dst):
                        try:
                            os.link(src, dst)
                        except OSError:
                            shutil.copy2(src, dst)

                    shutil.copytree(source, snapshot, copy_function=link_or_copy)
                elif source.is_file():
                    sections.ensure_dir(snapshot.parent, parents=True, exist_ok=True)
                    if snapshot.exists() and not sections.same_file(
                        source, snapshot
                    ):
                        snapshot.unlink()
                    if not snapshot.exists():
                        try:
                            os.link(source, snapshot)
                        except OSError:
                            sections.copy_file(source, snapshot)
                else:
                    # Nothing generated to snapshot; consumers fall
                    # back to the published dataset at their join.
                    snapshot = source
                sources[(node, name)] = snapshot
                events.setdefault((node, name), threading.Event()).set()

    def _await_dependencies(self, join):
        """Block at a generation join until scheduled dependencies publish.

        Standalone section imports have no scheduler callback and keep
        the seed-at-start behaviour. Scheduled setup sections start
        their game-only work alongside the map, then wait here and
        re-seed the true inputs from the freshly published dataset, so
        a stale or missing seed from before the map cannot leak in.
        The copy is serialised with publication: another section may
        swap the whole output tree while this section is joining.
        """
        local = self.__dict__.setdefault("_local", threading.local())
        wait = getattr(local, "wait_for", None)
        if wait is None:
            return
        wait(join)
        ready_sources = getattr(local, "ready_sources", {})
        with self.__dict__.setdefault("_publish_lock", threading.Lock()):
            for name in self._JOIN_SEEDS.get(join, ()):
                source = ready_sources.get(name, self.output / name)
                if not source.exists():
                    # A ready source can still vanish if its producer
                    # published and tore down before this join; the
                    # published dataset then holds the same file.
                    source = self.output / name
                if source.is_dir():
                    shutil.copytree(
                        source, self.build / "data" / name, dirs_exist_ok=True
                    )
                elif source.is_file():
                    sections.copy_file(source, self.build / "data" / name)
        for name in self._JOIN_REQUIRED.get(join, ()):
            if not (self.build / "data" / name).is_file():
                raise ValueError(
                    "Import the parent dataset first; missing " + name
                )

    def execute_encyclopedia(self):
        self.execute_addon("encyclopedia")

    def _failed_options(self, key, error):
        """User-facing import options a section failure should mark."""
        if isinstance(error, PartialImport):
            # An empty tuple is meaningful: only subparts with no
            # user-facing option failed (for example map extras), so
            # no option should be marked Failed Import.
            options = list(error.failed_options)
        else:
            options = []
        if not options and not isinstance(error, PartialImport):
            if key == "events":
                options = ["event-entries", "audio"]
            elif key == "map":
                options = ["map-mesh", "map-textures"]
            elif key in sections.GROUPS:
                options = [
                    part["key"]
                    for part in sections.selected(key, self.profile)
                ]
            else:
                options = [key]
        # The setup map node imports one named profile; record that
        # profile's mesh/textures, not every selected profile.
        local = self.__dict__.setdefault("_local", threading.local())
        profile_id = getattr(local, "map_profile_id", None)
        if profile_id:
            options = [
                f"map:{profile_id}:{option.removeprefix('map-')}"
                if option in ("map-mesh", "map-textures")
                else option
                for option in options
            ]
        return options

    def _partial_failed_options(self, key, failed, succeeded):
        """Options to mark Failed Import for a partial section publish."""
        if key == "map":
            local = self.__dict__.setdefault("_local", threading.local())
            if getattr(local, "artifact_spec", None) is not None:
                return list(getattr(local, "artifact_failed", []))
            options = []
            if {"terrain", "mesh3d", "world"} & set(failed):
                options.append("map-mesh")
            if "terrain-colours" in failed or (
                {"terrain", "world"} & set(failed)
                and "terrain-colours" not in succeeded
            ):
                options.append("map-textures")
            return options
        if key == "encyclopedia":
            return ["encyclopedia"]
        if key == "crafting":
            return ["crafting"]
        if key == "events":
            return (
                ["event-entries", "audio"]
                if "event-entries" in failed
                else ["audio"]
            )
        if key == "all":
            return []
        if key in sections.GROUPS:
            # Name the failed parts exactly: a later successful
            # entire-section reimport clears each part it proves,
            # and a failed sibling must not hide behind the group.
            return [part_id for part_id in failed if part_id != key]
        return [key]

    def execute_addon(
        self,
        key,
        skip_textures=False,
        wait_for=None,
        scheduled=False,
        scheduled_supplies=(),
    ):
        if not self.__dict__.get("_size_context"):
            self._size_context = {
                "mode": "section",
                "selected_options": [key],
                "selected_maps": [],
                "selected_textures": [],
            }
        emit(stage=key, message=f"Starting {key} section", progress=None)
        started = time.monotonic()
        outcome = "Finished"
        try:
            result = self._execute_addon(
                key,
                skip_textures=skip_textures,
                wait_for=wait_for,
                scheduled=scheduled,
                scheduled_supplies=scheduled_supplies,
            )
        except BaseException as error:
            # A failed section must not read as finished in the log; the
            # encyclopedia failure hid behind four "Finished" lines.
            # Also name the user-facing options that failed: the section
            # key is not always an option (events covers event-entries
            # and audio; the setup map covers one profile's mesh and
            # textures), and failure state is recorded per option.
            outcome = "Stopped"
            if not isinstance(error, ImportCancelled) and not self.user_cancelled():
                emit(
                    event="import-option-result",
                    stage=key,
                    option=key,
                    status="failed",
                    message=f"Failed Import: {key}",
                    detail=str(error)[:4096],
                )
                for option in self._failed_options(key, error):
                    if option != key:
                        emit(
                            event="import-option-result",
                            stage=key,
                            option=option,
                            status="failed",
                            message=f"Failed Import: {option}",
                            detail=str(error)[:4096],
                        )
                # A partial publish already activated its successful
                # subparts. Name them exactly, so failure state clears
                # only those options (event entries published while
                # audio failed must not stay marked, and vice versa).
                if isinstance(error, PartialImport):
                    for part in error.published:
                        emit(
                            event="import-option-result",
                            stage=key,
                            option=part,
                            status="succeeded",
                            message=f"Imported {part}",
                        )
            raise
        finally:
            # Never let a scheduler callback leak into later work on a
            # reused pool thread.
            local = self.__dict__.setdefault("_local", threading.local())
            local.wait_for = None
            duration = time.monotonic() - started
            self._timing().record("stage", key, duration)
            emit(
                stage=key,
                message=f"{outcome} {key} section in {format_duration(duration)}",
                progress=None,
            )
        if key != "fragment-models":
            emit(
                event="import-option-result",
                stage=key,
                option=key,
                status="succeeded",
                message=f"Imported {key}",
            )
            # Name every part this section actually imported, so a
            # successful entire-section reimport clears each part's
            # previous Failed Import (a field-guide failure must not
            # survive a 100% Tools reimport). Fragment models emit
            # their own result, including a graceful catalog
            # failure this success must not overwrite.
            for option in self._success_options(key, skip_textures):
                if option != key:
                    emit(
                        event="import-option-result",
                        stage=key,
                        option=option,
                        status="succeeded",
                        message=f"Imported {option}",
                    )
        return result

    def _success_options(self, key, skip_textures=False):
        """Part options a successful section import proves."""
        try:
            parts = sections.selected(key, self.profile)
        except ValueError:
            return []
        if key == "map":
            excluded = {"aurora-models", "base-models", "object-models"}
            local = self.__dict__.setdefault("_local", threading.local())
            if getattr(local, "artifact_spec", None) is not None:
                excluded |= {"terrain", "mesh3d", "terrain-colours"}
            parts = [part for part in parts if part["key"] not in excluded]
        if skip_textures:
            parts = [part for part in parts if part["key"] != "terrain-colours"]
        local = self.__dict__.setdefault("_local", threading.local())
        exact = getattr(local, "setup_exact_ids", None)
        if exact is not None:
            parts = [part for part in parts if part["key"] in exact]
        return [
            part["key"] for part in parts if part["key"] != "fragment-models"
        ]

    # Producer section for each prerequisite file a standalone
    # checkbox may need. A section enabled on its own must complete
    # on its own: missing prerequisites are imported first instead
    # of failing with "Import the parent dataset first".
    _PREREQUISITE_PRODUCERS = {
        "metadata.json": "world",
        "objects.bin": "world",
        "slots.bin": "world",
        "biomes.bin": "world",
        "cave-batches.json": "world",
        "catalog.json": "world",
        "mesh3d/terrain.bin": "terrain",
        "encyclopedia.json": "encyclopedia",
        "encyclopedia-prefab-data.json": "encyclopedia",
        "recipes.json": "recipes",
        "events.json": "event-entries",
        "planning.json": "planning",
        "overlay-sites.json": "sites",
        "tech-info.json": "item-data",
    }

    def _prepare_prerequisites(self, key):
        """Auto-import missing prerequisites for a standalone section.

        Covers catalog ``requires`` plus implicit tool inputs that
        are not catalogued (planning reads overlay-sites;
        encyclopedia details read metadata/tech-info/overlay/
        recipes/events). Only missing files trigger a producer, so
        a warm dataset pays nothing. Recursion is guarded: a
        producer preparing its own prerequisites (terrain -> world)
        is fine, a cycle is not.
        """
        local = self.__dict__.setdefault("_local", threading.local())
        preparing = getattr(local, "preparing", None)
        if preparing is None:
            preparing = local.preparing = set()
        if key in preparing:
            return
        preparing.add(key)
        try:
            parts = sections.selected(key, self.profile)
            owned = {name for part in parts for name in part["files"]}
            ids = {part["key"] for part in parts}
            needed = []
            for part in parts:
                needed.extend(part.get("requires", []))
            if "planning" in ids:
                needed.append("overlay-sites.json")
            if "encyclopedia-details" in ids:
                needed.extend(
                    (
                        "metadata.json",
                        "tech-info.json",
                        "overlay-sites.json",
                        "recipes.json",
                        "events.json",
                    )
                )
            # (file, producer) pairs, rechecked before each run:
            # world/sites/item-data share one generation, so the
            # first producer satisfies the rest.
            wanted = []
            for name in needed:
                if name in owned or (self.output / name).exists():
                    continue
                producer = self._PREREQUISITE_PRODUCERS.get(name)
                if producer and producer != key:
                    wanted.append((name, producer))
            if not wanted:
                return
            keep = self.args.keep_work
            self.args.keep_work = True
            try:
                done = set()
                for name, producer in wanted:
                    if producer in done or (self.output / name).exists():
                        continue
                    done.add(producer)
                    emit(
                        stage=key,
                        message=(
                            f"Importing {producer} first: "
                            f"{key} needs it and it is not imported yet"
                        ),
                        progress=None,
                    )
                    try:
                        self.execute_addon(producer)
                    except BaseException as error:  # noqa: BLE001
                        if self.user_cancelled():
                            raise
                        # A failed prerequisite must not discard the
                        # parts of this section that can publish
                        # without it (encyclopedia entries when the
                        # map fails); the dependent part fails on
                        # its own missing input below.
                        emit(
                            stage=key,
                            message=(
                                f"Prerequisite {producer} failed ({error}); "
                                f"continuing {key} without it"
                            ),
                            progress=None,
                        )
            finally:
                self.args.keep_work = keep
        finally:
            preparing.discard(key)

    def _execute_addon(
        self,
        key,
        skip_textures=False,
        wait_for=None,
        scheduled=False,
        scheduled_supplies=(),
    ):
        local = self.__dict__.setdefault("_local", threading.local())
        local.wait_for = wait_for
        # Scheduled setup sections have their dependencies in the DAG;
        # the recursive preparation below is for standalone imports.
        if (
            not scheduled
            and self.profile.events_before_planning
            and key in {"base-planner", "planning", "field-guide"}
            and not (self.output / "events.json").is_file()
        ):
            keep = self.args.keep_work
            self.args.keep_work = True
            try:
                self.execute_addon("event-entries")
            finally:
                self.args.keep_work = keep
        if key == "field-guide" and not scheduled:
            # Prepare missing reference inputs once; never rerun expensive prefab reads
            # when an already imported reference dataset can supply the food tables.
            keep = self.args.keep_work
            self.args.keep_work = True
            try:
                prefabs = sections.read(
                    self.output, "encyclopedia-prefab-data.json", {}
                )
                if prefabs.get("extraction_version", 0) < 10:
                    self.execute_addon("encyclopedia")
                if not (self.output / "planning.json").is_file():
                    self.execute_addon("planning")
            finally:
                self.args.keep_work = keep
        if not scheduled and key not in ("map", "all"):
            self._prepare_prerequisites(key)
        parts = sections.selected(key, self.profile)
        if key == "map":
            parts = [
                p
                for p in parts
                if p["key"] not in ("aurora-models", "base-models", "object-models")
            ]  # Optional media imports separately.
        if skip_textures:
            parts = [p for p in parts if p["key"] != "terrain-colours"]
        artifact_spec = getattr(local, "artifact_spec", None)
        if key == "map" and artifact_spec is not None:
            # Modular setup: grids/mesh/palette/mapping are artifacts,
            # never duplicated into the core dataset publish.
            parts = [
                p for p in parts
                if p["key"] not in ("terrain", "mesh3d", "terrain-colours")
            ]
        exact_ids = getattr(local, "setup_exact_ids", None)
        if exact_ids is not None:
            # Advanced setup: publish exactly the visible selection.
            # Coupled generation may produce sibling files in the
            # build tree, but only selected parts are owned/published.
            parts = [p for p in parts if p["key"] in exact_ids]
        manifest = sections.read(self.output, "manifest.json", {})
        assembly = hashlib.sha256(
            (self.game / "Managed/Assembly-CSharp.dll").read_bytes()
        ).hexdigest()
        # A dataset with files but no manifest identity cannot be
        # proven to belong to this game: merging a section into it
        # could mix two games/versions and then stamp the result
        # with this game's assembly. An empty output (cold setup)
        # has nothing to mix and stays allowed.
        has_dataset = self.output.is_dir() and any(
            entry.name not in ("map-imports", "mesh-depth", "map-artifacts")
            and not is_ignorable_metadata(entry.name)
            for entry in self.output.iterdir()
        )
        if has_dataset and manifest.get("source_assembly_sha256") != assembly:
            raise ValueError(
                "The selected game differs from this cache. Import all game data first."
            )
        if manifest.get("game_id") not in (None, self.profile.id):
            raise ValueError(
                "The selected game differs from this cache. Import all game data first."
            )
        owned = [name for part in parts for name in part["files"]]
        ids = {p["key"] for p in parts}
        local.current_ids = ids
        # Rasterization produces the internal mesh even when the 3D world viewer
        # is unavailable. Include these outputs before checking texture inputs.
        if "terrain" in ids:
            owned = list(dict.fromkeys([*owned, "mesh3d"]))
        # A scheduled section may start before its prerequisites exist
        # in the published dataset: the DAG supplies them in-run and
        # the section joins on their producers before reading them
        # (field-guide is the catalog case). Checking only the output
        # tree here made every cold setup import fail instantly, then
        # abort the map and every sibling section. Prerequisites with
        # no selected producer still fail immediately, as standalone
        # section imports do.
        available = [*owned, *scheduled_supplies]
        for part in parts:
            for dependency in part.get("requires", []):
                supplied = any(
                    dependency == name
                    or dependency.startswith(name + "/")
                    or name.startswith(dependency + "/")
                    for name in available
                )
                if not (self.output / dependency).exists() and not supplied:
                    raise ValueError(
                        "Import the parent dataset first; missing " + dependency
                    )
        seed = [
            "metadata.json",
            "tech-info.json",
            "encyclopedia.json",
            "encyclopedia-details.json",
            "encyclopedia-prefab-data.json",
            "recipes.json",
            "events.json",
            "planning.json",
            "catalog.json",
        ]
        if any(p["group"] == "Map" for p in parts) and key not in (
            "terrain-colours",
            "aurora-models",
            "base-models",
            "object-models",
        ):
            seed = list(
                dict.fromkeys(
                    [*required_files(self.profile), *seed]
                )
            )
        # Snapshot seeds under the publish lock: scheduled sections
        # start while siblings may swap the whole output tree, and a
        # seed source must not vanish or change mid-copy. Join seeds
        # are re-copied after their producers publish, so an early
        # snapshot can never substitute for the in-run output.
        with self.__dict__.setdefault("_publish_lock", threading.Lock()):
            for name in seed:
                if (self.output / name).is_file():
                    sections.copy_file(
                        self.output / name, self.build / "data" / name
                    )
        self.total = 5
        # Failure isolation inside a composite section: each subpart
        # generates independently where its inputs allow, successful
        # subparts publish, and failed subparts keep their previously
        # published data. Only after publishing does the section report
        # PartialImport, so a terrain failure no longer discards a
        # finished world catalog and an encyclopedia-details join
        # failure no longer discards entries/images/prefab statistics.
        # A user cancel is the exception: it publishes nothing new.
        catalog_files = {part["key"]: part["files"] for part in parts}
        succeeded = {}
        failed = {}
        extra_owned = []

        def mark_failed(part_ids, error):
            for part_id in part_ids:
                if part_id in ids:
                    failed.setdefault(part_id, error)

        def attempt(part_ids, run, requires=()):
            part_ids = [
                part_id
                for part_id in part_ids
                if part_id in ids
                and part_id not in succeeded
                and part_id not in failed
            ]
            if not part_ids:
                return False
            missing = [name for name in requires if name in failed]
            if missing:
                mark_failed(
                    part_ids,
                    DependencyFailed(
                        f"{', '.join(part_ids)} needs "
                        f"{', '.join(missing)} from this import, which failed"
                    ),
                )
                return False
            try:
                run()
                # Exit success is not completeness: a tool that
                # silently dropped its records (or wrote an empty
                # shell) must fail this part here, while sibling
                # parts can still publish, instead of marking the
                # part succeeded and failing the whole publish later.
                missing = [
                    name
                    for part_id in part_ids
                    for name in catalog_files[part_id]
                    if not _entry_has_content(self.build / "data" / name)
                ]
                if missing:
                    raise ValueError(
                        ", ".join(part_ids)
                        + " did not generate "
                        + ", ".join(missing)
                    )
            except BaseException as error:  # noqa: BLE001 - recorded below
                if self.user_cancelled():
                    raise
                mark_failed(part_ids, error)
                return False
            for part_id in part_ids:
                succeeded[part_id] = list(catalog_files[part_id])
            return True

        sampled = False
        map_ids = [part["key"] for part in parts if part["group"] == "Map"]
        # Unfinished-only imports run their model attempts below;
        # the ordinary map branch would regenerate world/terrain
        # outputs that are not owned or published here.
        if map_ids and key != "terrain-colours" and any(
            part_id not in ("aurora-models", "base-models", "object-models")
            for part_id in map_ids
        ):
            single = key if key in map_ids and key not in ("map", "all") else None
            if single is not None:
                def run_single(single=single):
                    if single not in (
                        "terrain",
                        "mesh3d",
                        "aurora-models",
                        "base-models",
                        "object-models",
                    ):
                        self.schema()
                    if single == "mesh3d":
                        self.rasterize(mesh_only=True)
                    elif single == "terrain":
                        self.rasterize()
                    elif single == "world_features":
                        self.world_features()
                    elif single == "lifepod":
                        self.spawn_area()
                    elif single == "aurora":
                        self.aurora()
                    elif single == "aurora-models":
                        self.aurora_models()
                    elif single == "base-models":
                        self.base_models()
                    elif single == "object-models":
                        self.object_models()
                    elif single in ("sea-treader", "vehicle-bay"):
                        self.routes()
                    elif single in ("world", "sites", "item-data"):
                        self.world_data()

                if attempt([single], run_single) and single == "terrain":
                    # Raster-aligned metadata/biomes publish with a
                    # standalone terrain refresh, as before.
                    extra_owned += ["mesh3d", "metadata.json", "biomes.bin"]
            else:
                branch_parts = [
                    part_id
                    for part_id in map_ids
                    if part_id
                    not in ("aurora-models", "base-models", "object-models")
                ]
                outcome = None
                try:
                    self.schema()
                    artifact_plan = getattr(local, "artifact_plan", None)
                    palette_wanted = bool(artifact_plan) and any(
                        entry["kind"] == "palette"
                        for entry in artifact_plan["generate"]
                    )
                    outcome = self.map_data(
                        selected=exact_ids,
                        textures=(
                            palette_wanted
                            if artifact_spec is not None
                            else "terrain-colours" in ids
                        ),
                        sample="terrain-colours" in ids,
                        **(
                            {"artifact_spec": artifact_spec}
                            if artifact_spec is not None
                            else {}
                        ),
                    )
                except BaseException as error:  # noqa: BLE001 - recorded
                    if self.user_cancelled():
                        raise
                    mark_failed(branch_parts, error)
                if outcome is not None:
                    sampled = outcome["sampled"]
                    failures = outcome["failures"]
                    failed_parts = {}
                    if artifact_spec is not None:
                        # Artifact failures carry their own result keys
                        # (already emitted); core parts still publish.
                        for branch in (
                            "map-terrain", "map-materials", "map-artifacts",
                        ):
                            if branch in failures:
                                failed["map-artifacts"] = failures[branch]
                                local.artifact_failed = list(
                                    getattr(
                                        failures[branch],
                                        "artifact_failed",
                                        [],
                                    )
                                )
                    if "map-terrain" in failures:
                        for part_id in ("terrain", "mesh3d", "terrain-colours"):
                            failed_parts[part_id] = failures["map-terrain"]
                    if "map-world" in failures:
                        for part_id in (
                            "world",
                            "sites",
                            "item-data",
                            "world_features",
                        ):
                            failed_parts[part_id] = failures["map-world"]
                    if "map-materials" in failures:
                        failed_parts.setdefault(
                            "terrain-colours", failures["map-materials"]
                        )
                    for part_id in (
                        "lifepod",
                        "aurora",
                        "sea-treader",
                        "vehicle-bay",
                        "terrain-colours",
                    ):
                        if part_id in failures:
                            failed_parts[part_id] = failures[part_id]
                    # Coherence: new world metadata at a different
                    # width must not publish over retained terrain
                    # rasters (or vice versa); the pair would fail
                    # validation and lose both. Publish the rest and
                    # preserve the previous coherent pair instead.
                    previous_width = sections.read(
                        self.output, "metadata.json", {}
                    ).get("width")
                    selected_width = getattr(
                        self.args, "terrain_resolution", 2048
                    )
                    if (
                        artifact_spec is None
                        and (self.output / "depth-surface.bin").is_file()
                        and previous_width not in (None, selected_width)
                    ):
                        if "terrain" in failed_parts and "world" not in failed_parts:
                            failed_parts["world"] = DependencyFailed(
                                "world metadata width would not match the "
                                "retained terrain; preserving the previous "
                                "world and terrain pair"
                            )
                        elif "world" in failed_parts and "terrain" not in failed_parts:
                            for part_id in ("terrain", "mesh3d", "terrain-colours"):
                                failed_parts[part_id] = DependencyFailed(
                                    "terrain width would not match the "
                                    "retained world metadata; preserving "
                                    "the previous world and terrain pair"
                                )
                    for part_id in branch_parts:
                        if part_id in failed_parts:
                            failed[part_id] = failed_parts[part_id]
                            continue
                        missing = [
                            name
                            for name in catalog_files[part_id]
                            if not _entry_has_content(self.build / "data" / name)
                        ]
                        if missing:
                            failed[part_id] = ValueError(
                                part_id
                                + " did not generate "
                                + ", ".join(missing)
                            )
                        else:
                            succeeded[part_id] = list(catalog_files[part_id])
                    if "terrain" in succeeded:
                        extra_owned.append("mesh3d")
        attempt(["base-planner"], self.base_planner)
        attempt(["aurora-models"], self.aurora_models)
        attempt(["base-models"], self.base_models)
        attempt(["object-models"], self.object_models)
        if "terrain-colours" in ids and not sampled:
            attempt(
                ["terrain-colours"],
                lambda: self.terrain_colours(
                    self.build / "data"
                    if {"terrain", "mesh3d"} & set(succeeded)
                    else self.output,
                    # map_data already extracted materials alongside
                    # terrain when this is a map/all import.
                    materials_ready=key in ("map", "all"),
                ),
            )
        attempt(
            [
                part_id
                for part_id in ("encyclopedia-entries", "encyclopedia-images")
                if part_id in ids
            ],
            self.encyclopedia,
        )
        attempt(["planning"], self.planning)
        attempt(["fragment-models"], self.fragment_models)
        if "recipes" in ids:
            def run_recipes():
                self.schema()
                self.recipes(icons=False)

            attempt(["recipes"], run_recipes)
        if "icons" in ids:
            def run_icons():
                if "recipes" not in ids:
                    sections.copy_file(
                        self.output / "recipes.json",
                        self.build / "data/recipes.json",
                    )
                self.icons()

            attempt(
                ["icons"],
                run_icons,
                requires=("recipes",) if "recipes" in ids else (),
            )
        if "event-entries" in ids:
            def run_events():
                self.schema(events=True)
                self.events(audio=False)

            attempt(["event-entries"], run_events)
        if "audio" in ids:
            def run_audio():
                self.schema(events=True)
                if "event-entries" not in ids:
                    sections.copy_file(
                        self.output / "events.json",
                        self.build / "data/events.json",
                    )
                self.event_audio()

            attempt(
                ["audio"],
                run_audio,
                requires=("event-entries",) if "event-entries" in ids else (),
            )
        if "encyclopedia-details" in ids:
            # Prefab statistics publish even when the details join on
            # the map/crafting/events fails; details preserve their
            # previously published copy in that case.
            context = None
            try:
                context = self._encyclopedia_prefabs()
                if not _entry_has_content(
                    self.build / "data/encyclopedia-prefab-data.json"
                ):
                    raise ValueError(
                        "encyclopedia-details did not generate "
                        "encyclopedia-prefab-data.json"
                    )
                succeeded["encyclopedia-details"] = [
                    "encyclopedia-prefab-data.json"
                ]
            except BaseException as error:  # noqa: BLE001 - recorded
                if self.user_cancelled():
                    raise
                failed["encyclopedia-details"] = error
            if context is not None:
                if "encyclopedia-entries" in failed:
                    failed["encyclopedia-details"] = DependencyFailed(
                        "encyclopedia-details needs encyclopedia-entries "
                        "from this import, which failed"
                    )
                else:
                    try:
                        self._encyclopedia_details(context)
                        if not _entry_has_content(
                            self.build / "data/encyclopedia-details.json"
                        ):
                            raise ValueError(
                                "encyclopedia-details did not generate "
                                "encyclopedia-details.json"
                            )
                    except BaseException as error:  # noqa: BLE001
                        if self.user_cancelled():
                            raise
                        failed["encyclopedia-details"] = error
                    else:
                        succeeded["encyclopedia-details"].append(
                            "encyclopedia-details.json"
                        )
                        if (self.build / "data/tech-info.json").is_file():
                            extra_owned.append("tech-info.json")
        if "field-guide" in ids:
            if (
                "encyclopedia-details" in ids
                and "encyclopedia-prefab-data.json"
                not in succeeded.get("encyclopedia-details", [])
            ):
                mark_failed(
                    ["field-guide"],
                    DependencyFailed(
                        "field-guide needs encyclopedia-prefab-data.json "
                        "from this import, which failed"
                    ),
                )
            else:
                attempt(
                    ["field-guide"],
                    self.field_guide,
                    requires=("planning",) if "planning" in ids else (),
                )
        publish_parts = [
            {**part, "files": succeeded[part["key"]]}
            for part in parts
            if part["key"] in succeeded
        ]
        publish_ids = set(succeeded)
        publish_owned = list(
            dict.fromkeys(
                [
                    name
                    for part in publish_parts
                    for name in part["files"]
                ]
                + extra_owned
            )
        )
        partial = None
        if failed:
            ordered_failed = [
                part["key"] for part in parts if part["key"] in failed
            ] + [part_id for part_id in failed if part_id not in ids]
            partial = PartialImport(
                key,
                published=[
                    part["key"] for part in parts if part["key"] in succeeded
                ],
                failed=ordered_failed,
                errors=failed,
                failed_options=self._partial_failed_options(
                    key, failed, succeeded
                ),
            )
            if not succeeded:
                raise partial
        # Setup groups defer publication so the whole group clones,
        # checksums, validates and activates once. The job records its
        # own build tree because isolated addons generate in parallel
        # trees that outlive generation until the group publish has
        # staged their owned entries.
        deferred = self.__dict__.get("_deferred_publish_jobs")
        if deferred is not None:
            deferred.append(
                dict(
                    key=key,
                    parts=publish_parts,
                    ids=publish_ids,
                    owned=publish_owned,
                    manifest=manifest,
                    assembly=assembly,
                    skip_textures=skip_textures,
                    source=self.build / "data",
                )
            )
            if partial is not None:
                raise partial
            return
        # Merge only media links when replacing a subtype; preserve the
        # other subtype. Publication swaps the whole output tree, and
        # the merges above it read the current dataset; serialise that
        # tail while generation of independent addons runs in parallel
        # isolated build trees. A publish failure here publishes
        # nothing and preserves the previous dataset whole.
        with self.__dict__.setdefault("_publish_lock", threading.Lock()):
            result = self._publish_addon(
                key,
                publish_parts,
                publish_ids,
                publish_owned,
                manifest,
                assembly,
                skip_textures,
            )
        if partial is not None:
            raise partial
        return result

    def _publish_phase(self, name, work):
        """Run one publish subphase, labelled in the timing summary."""
        started = time.monotonic()
        try:
            return work()
        finally:
            duration = time.monotonic() - started
            self._timing().record("tool", "Publish: " + name, duration)
            emit(
                stage="Finalising import",
                message=f"Publish {name} finished in {format_duration(duration)}",
                progress=None,
            )

    def _publish_addon(self, key, parts, ids, owned, manifest, assembly, skip_textures):
        return self._publish_jobs(
            [
                dict(
                    key=key,
                    parts=parts,
                    ids=set(ids),
                    owned=list(owned),
                    manifest=manifest,
                    assembly=assembly,
                    skip_textures=skip_textures,
                    source=self.build / "data",
                )
            ]
        )

    def _publish_jobs(self, jobs):
        """Publish one or more generated sections in a single swap.

        All-or-nothing: merges read the pre-publish dataset, owned
        entries stage into one ready tree, checksums cover only owned
        (plus previously unrecorded) files, validation runs once per
        validator in parallel, and activation is a single rename swap.
        Any failure before activation leaves the previous dataset live
        and says so; there is no silent partial group publish.
        """
        keys = [job["key"] for job in jobs]
        if len(jobs) > 1:
            emit(
                stage="Finalising import",
                message=(
                    "Publishing "
                    + ", ".join(keys)
                    + " together; the previous dataset stays live until "
                    "the whole group validates"
                ),
                progress=None,
            )
        ready = getattr(self, "scratch", self.output.parent) / (self.output.name + ".ready-" + uuid.uuid4().hex)
        try:
            for job in jobs:
                self._merge_publish_job(job)
            self.check_cancel()
            self.finalising("Preparing updated data and retaining unchanged files", 0.0)
            stats = {}

            def clone():
                if not self.output.exists():
                    sections.ensure_dir(ready, parents=True)
                    return {}
                def retained(count, name):
                    self.check_cancel()
                    self.finalising(f"Retaining unchanged files: {count:,}, {name}")

                return sections.clone_unchanged(
                    self.output, ready, retained, stats=stats
                )

            cloned = self._publish_phase("retain unchanged files", clone)
            removed = []
            # Replacing the mesh without resampling colours would publish
            # bindings for the old geometry; drop them instead of
            # leaving an enabled-but-blank terrain toggle. Only when the
            # mesh actually publishes: a partial map publish that
            # retained the previous mesh (terrain failed, textures
            # skipped or not) must keep its matching previous colours.
            if any(job["ids"] & {"terrain", "mesh3d"} for job in jobs) and not any(
                "terrain-colours" in job["ids"] for job in jobs
            ):
                removed.append("terrain-colours")
                sections.remove_tree(ready / "terrain-colours", ignore_errors=True)

            def stage():
                def copied(fraction, detail):
                    self.check_cancel()
                    self.finalising("Copying " + detail, 0.4 * fraction)

                return sections.stage_owned(ready, jobs, copied, stats=stats)

            known = self._publish_phase("stage owned data", stage)
            if stats.get("copied"):
                emit(
                    stage="Finalising import",
                    message=(
                        f"Hardlink fallback copied {stats['copied']:,} file(s), "
                        f"{stats.get('copied_bytes', 0):,} bytes during publish"
                    ),
                    progress=None,
                )
            manifest = sections.read(self.output, "manifest.json", {}) or jobs[0]["manifest"]
            manifest.update(
                schema_version=SCHEMA_VERSION,
                source_assembly_sha256=jobs[0]["assembly"],
                source_game=str(self.game),
                game_id=game_id(self.game),
                created_unix=int(time.time()),
            )
            if any("terrain" in job["ids"] for job in jobs):
                manifest["terrain"] = {
                    "resolution": getattr(self.args, "terrain_resolution", 2048),
                    "pixel_metres": 4096 / getattr(self.args, "terrain_resolution", 2048),
                    "source": (
                        "CompiledOctreesCache/LOD0"
                        if getattr(self.args, "terrain_source", "mini2") == "full"
                        else "WorldMeshes/Mini2"
                    ),
                }
            owned = list(
                dict.fromkeys(name for job in jobs for name in job["owned"])
            )
            retained, missing = sections.retained_hashes(
                cloned, manifest.get("files", {}), owned, removed=removed
            )
            self.finalising("Calculating file checksums", 0.4)

            def checksum():
                def hashed(fraction, name):
                    self.check_cancel()
                    self.finalising("Checking " + name, 0.4 + 0.35 * fraction)

                return sections.staged_hashes(
                    ready,
                    self.output,
                    manifest.get("files", {}),
                    hashed,
                    known=known,
                    retained=retained,
                    owned=[*owned, *missing],
                )

            manifest["files"] = self._publish_phase("checksums", checksum)
            (ready / "manifest.json").write_text(
                json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
            )
            self.finalising("Validating imported data", 0.75)
            self._publish_phase("validate", lambda: self._validate_publish(jobs, ready))
            self.check_cancel()
            self._publish_phase("activate", lambda: self.activate(ready))
            for job in jobs:
                self._record_published(job["key"], job["owned"])
        except BaseException:
            if ready.exists():
                emit(
                    stage="Finalising import",
                    message=(
                        "Publish of "
                        + ", ".join(keys)
                        + " did not complete; the previous dataset was retained"
                    ),
                    progress=None,
                )
                sections.defer_remove(
                    ready,
                    logger=lambda message: emit(
                        stage="Finalising import", message=message, progress=None
                    ),
                )
            raise
        for key in keys:
            emit(
                event="complete",
                stage="Complete",
                message="Imported " + key + " data is ready.",
                progress=1.0,
                output=str(self.output),
            )

    def _merge_publish_job(self, job):
        """Reconnect preserved media subtype links for one section."""
        ids, owned, source = job["ids"], job["owned"], job["source"]
        if "recipes" in ids and "icons" not in ids:
            doc = sections.apply_icons(
                sections.read(source, "recipes.json"),
                sections.icon_index(self.output),
                self.output,
            )
            (source / "recipes.json").write_text(
                json.dumps(doc) + "\n", encoding="utf-8"
            )
        if "icons" in ids and "recipes" not in ids and "recipes.json" not in owned:
            owned.append("recipes.json")
        if "event-entries" in ids and "audio" not in ids:
            index = sections.read(
                self.output, "event-audio.json"
            ) or sections.audio_index(
                sections.read(self.output, "events.json", {"events": []})
            )
            doc = sections.apply_audio(
                sections.read(source, "events.json"), index, self.output
            )
            (source / "events.json").write_text(
                json.dumps(doc) + "\n", encoding="utf-8"
            )
        if "audio" in ids and "event-entries" not in ids and "events.json" not in owned:
            owned.append("events.json")
        if "encyclopedia-images" in ids and "encyclopedia-entries" not in ids:
            old = sections.read(self.output, "encyclopedia.json")
            new = sections.read(source, "encyclopedia.json")
            images = {e["id"]: e.get("image") for e in new["entries"]}
            for entry in old["entries"]:
                entry["image"] = images.get(entry["id"])
            (source / "encyclopedia.json").write_text(
                json.dumps(old) + "\n", encoding="utf-8"
            )
            if "encyclopedia.json" not in owned:
                owned.append("encyclopedia.json")
        if "encyclopedia-entries" in ids and "encyclopedia-images" not in ids:
            doc = sections.read(source, "encyclopedia.json")
            for entry in doc["entries"]:
                if entry.get("image") and not (self.output / entry["image"]).is_file():
                    entry["image"] = None
            (source / "encyclopedia.json").write_text(
                json.dumps(doc) + "\n", encoding="utf-8"
            )

    def _validate_publish(self, jobs, ready):
        """Each validator once, independent validators in parallel."""
        validators = []
        # An encyclopedia refresh does not alter or need to rescan
        # multi-gigabyte terrain. validate_data already validates the
        # view mesh, so the standalone mesh check only runs when the
        # full dataset check cannot.
        if any(
            any(p["group"] == "Map" for p in job["parts"])
            and job["key"]
            not in ("terrain-colours", "aurora-models", "base-models", "object-models")
            for job in jobs
        ):
            if all(
                (ready / name).is_file()
                for name in required_files(self.profile)
            ):
                validators.append(("dataset", lambda: validate_data(ready)))
            elif (ready / "mesh3d").exists():
                validators.append(
                    ("view mesh", lambda: validate_view_mesh(ready / "mesh3d"))
                )
        if any("terrain-colours" in job["ids"] for job in jobs):
            validators.append(
                ("terrain colours", lambda: validate_terrain_colours(ready))
            )
        if any(
            any(p["group"] == "Encyclopedia" for p in job["parts"]) for job in jobs
        ):
            validators.append(
                ("encyclopedia reference", lambda: validate_reference_data(ready))
            )
        if any("base-planner" in job["ids"] for job in jobs):
            validators.append(
                ("base planner", lambda: validate_base_planner(ready))
            )
        if (ready / "fragment-models/index.json").is_file() and any(
            job["ids"] & {"fragment-models", "planning"}
            or any(p["group"] == "Map" for p in job["parts"])
            for job in jobs
        ):
            # Provenance only gates a job that imports fragment
            # models itself; a planning/map publish must not fail
            # wholesale because a retained, unselected fragment
            # dataset went stale. Integrity still always checks.
            fresh = any("fragment-models" in job["ids"] for job in jobs)
            validators.append(
                (
                    "fragment models",
                    lambda: validate_fragment_models(ready, check_provenance=fresh),
                )
            )
        if len(validators) <= 1:
            for _, validate in validators:
                validate()
            return
        errors = {}
        with concurrent.futures.ThreadPoolExecutor(
            max_workers=cache_key.capped_workers(min(4, len(validators)))
        ) as pool:
            futures = {
                pool.submit(validate): name for name, validate in validators
            }
            for future in concurrent.futures.as_completed(futures):
                try:
                    future.result()
                except BaseException as error:  # noqa: BLE001 - re-raised below
                    errors[futures[future]] = error
        for name, _ in validators:
            if name in errors:
                raise errors[name]

    # Work subdirectories whose contents are reusable caches shared with
    # the main build tree when an addon generates in isolation.
    _SHARED_WORK = (
        "asset-export-cache",
        "event-audio-cache",
        "encyclopedia-prefabs",
        "encyclopedia-textures",
        "base-planner",
        "base-models",
        "object-models",
        "fragment-models",
        "section-cache",
        "terrain-cache",
        "terrain-colours-materials",
        # Map-stage capability dumps: the encyclopedia stage reuses
        # them via --existing instead of re-exporting every prefab.
        "capability-prefabs",
    )

    def _addon_in_isolation(
        self, key, keep=False, wait_for=None, scheduled=False, scheduled_supplies=()
    ):
        """Run one setup addon in its own build tree (parallel-safe).

        Tools and schema evidence are copied (small); reusable work
        caches are linked back to the main build so reimports keep
        their hits. Symlinks fall back to Windows junctions (no
        privilege needed); only when both fail does the addon start
        with cold caches, and that is logged per directory instead of
        silently losing every cache hit and paying full teardown.
        Teardown renames the tree aside for background deletion and
        never recurses through a link into the shared caches. With
        ``keep`` the tree survives until the group publish has staged
        its owned entries; the caller then tears it down.
        """
        main = self.__dict__.get("_build", self.build)
        isolated = self.scratch / ("build-" + key)
        setup_started = time.monotonic()
        if isolated.exists() or isolated.is_symlink():
            sections.defer_remove(isolated)
        sections.ensure_dir(isolated / "data", parents=True)
        sections.ensure_dir(isolated / "work")
        for name in ("tools", "evidence"):
            source = main / name
            if source.is_dir():
                shutil.copytree(
                    source,
                    isolated / name,
                    ignore=shutil.ignore_patterns("__pycache__"),
                )
            else:
                sections.ensure_dir(isolated / name)
        cold = []
        junctions = 0
        for name in self._SHARED_WORK:
            source = main / "work" / name
            sections.ensure_dir(source, parents=True, exist_ok=True)
            try:
                kind = sections.link_dir(source, isolated / "work" / name)
                junctions += kind == "junction"
            except OSError as error:
                cold.append(name)
                emit(
                    stage=key,
                    message=(
                        f"Shared work link failed for {name} ({error}); "
                        "this section starts with a cold cache for it"
                    ),
                    progress=None,
                )
                sections.ensure_dir(isolated / "work" / name)
        if junctions:
            emit(
                stage=key,
                message=(
                    f"Symlinks unavailable; shared work caches linked with "
                    f"{junctions} Windows junction(s)"
                ),
                progress=None,
            )
        self._timing().record(
            "tool",
            "Isolation setup: " + key,
            time.monotonic() - setup_started,
        )
        self.build = isolated
        try:
            self.execute_addon(
                key,
                wait_for=wait_for,
                scheduled=scheduled,
                scheduled_supplies=scheduled_supplies,
            )
        finally:
            self.build = main
            if not keep:
                self._teardown_isolation(key, isolated)
        return isolated

    def _teardown_isolation(self, key, isolated):
        started = time.monotonic()
        sections.defer_remove(
            isolated,
            logger=lambda message: emit(
                stage=key, message=message, progress=None
            ),
        )
        self._timing().record(
            "tool", "Isolation teardown: " + key, time.monotonic() - started
        )

    def _profile_in_isolation(self, option, textured):
        """Import an extra map profile beside addon sections.

        map_profiles.execute activates into output/map-imports and
        reads core seed files from the output, while addon publication
        swaps the whole output tree; running it directly against the
        live output could lose the profile in a swap or clone a
        half-activated tree. Instead it runs against a proxy output
        (seed files and any existing profile snapshot taken under the
        publish lock) in an isolated build tree with its own args, and
        the finished profile is activated into the real output under
        the publish lock. Generation therefore overlaps addon
        generation and publication; only the seed snapshot and final
        activation serialise with publishes.
        """
        import map_profiles

        main = self.__dict__.get("_build", self.build)
        isolated = self.scratch / ("build-profile-" + option["id"])
        proxy_output = self.scratch / ("profile-output-" + option["id"])
        for folder in (isolated, proxy_output):
            if folder.exists() or folder.is_symlink():
                shutil.rmtree(folder, ignore_errors=True)
        sections.ensure_dir(isolated / "data", parents=True)
        sections.ensure_dir(isolated / "work")
        for name in ("tools", "evidence"):
            source = main / name
            if source.is_dir():
                shutil.copytree(
                    source,
                    isolated / name,
                    ignore=shutil.ignore_patterns("__pycache__"),
                )
            else:
                sections.ensure_dir(isolated / name)
        for name in self._SHARED_WORK:
            source = main / "work" / name
            sections.ensure_dir(source, parents=True, exist_ok=True)
            try:
                (isolated / "work" / name).symlink_to(
                    source, target_is_directory=True
                )
            except OSError:
                sections.ensure_dir(isolated / "work" / name)
        sections.ensure_dir(proxy_output, parents=True)
        target = self.output / "map-imports" / option["id"]
        proxy_target = proxy_output / "map-imports" / option["id"]
        with self.__dict__.setdefault("_publish_lock", threading.Lock()):
            for name in map_profiles.SEED:
                source = self.output / name
                if source.is_file():
                    sections.copy_file(source, proxy_output / name)
            previous = sections.read(target, "profile.json", {})
            if previous:
                # A textures-only import samples onto the existing mesh;
                # a mesh import rebuilds mesh/colours from the seeds and
                # needs only the previous profile record (fingerprint
                # and readiness) in the proxy.
                sections.ensure_dir(proxy_target, parents=True)
                sections.copy_file(
                    target / "profile.json", proxy_target / "profile.json"
                )
                if previous.get("mesh_ready") and not previous.get(
                    "textures_ready"
                ):
                    for name in (*map_profiles.MAP_FILES, "mesh3d"):
                        source = target / name
                        if source.is_dir():
                            shutil.copytree(
                                source, proxy_target / name, copy_function=os.link
                            )
                        elif source.is_file():
                            sections.copy_file(source, proxy_target / name)
            before = (
                (proxy_target / "profile.json").read_bytes()
                if (proxy_target / "profile.json").is_file()
                else None
            )
        proxy = copy.copy(self)
        proxy.args = copy.copy(self.args)
        proxy.output = proxy_output
        proxy.env = dict(getattr(self, "env", {}))
        proxy.rasterizers = {}
        proxy.__dict__["_local"] = threading.local()
        proxy.__dict__["_build"] = isolated
        proxy.build = isolated
        proxy.stage = self.stage
        proxy.log = self.log
        proxy._suppress_profile_timing = True
        started = time.monotonic()
        try:
            # Setup rebuilds the first profile unconditionally; extra
            # selected profiles must refresh too, not keep a stale
            # pre-fix import that profile.json still calls ready.
            map_profiles.execute(
                proxy,
                option["id"],
                "all" if textured else "mesh",
                "reimport",
            )
            after = (
                (proxy_target / "profile.json").read_bytes()
                if (proxy_target / "profile.json").is_file()
                else None
            )
            if after is not None and after != before:
                self.check_cancel()
                with self.__dict__.setdefault("_publish_lock", threading.Lock()):
                    map_profiles.safe_tree(target)
                    sections.ensure_dir(target.parent, parents=True, exist_ok=True)
                    map_profiles.activate(proxy_target, target)
            for part in ("mesh", "textures") if textured else ("mesh",):
                option_key = f"map:{option['id']}:{part}"
                emit(
                    event="import-option-result",
                    stage="profile-" + option["id"],
                    option=option_key,
                    status="succeeded",
                    message=f"Imported {option_key}",
                )
        except BaseException as error:
            if not self.user_cancelled():
                for part in ("mesh", "textures") if textured else ("mesh",):
                    option_key = f"map:{option['id']}:{part}"
                    emit(
                        event="import-option-result",
                        stage="profile-" + option["id"],
                        option=option_key,
                        status="failed",
                        message=f"Failed Import: {option_key}",
                        detail=str(error)[:4096],
                    )
            raise
        finally:
            self._timing().record(
                "stage", "profile-" + option["id"], time.monotonic() - started
            )
            shutil.rmtree(isolated, ignore_errors=True)
            shutil.rmtree(proxy_output, ignore_errors=True)

    def _parallel_dag(self, nodes):
        """Run named nodes concurrently respecting start/join dependencies.

        Each node is (name, start_deps, joins, run): it starts once its
        start_deps have finished, and run(wait_for) may block at named
        joins (see _await_dependencies) until those nodes finish. That
        lets a section do its game-only generation alongside the map
        and only wait where it truly reads another section's output.

        Failure isolation: a failed node never aborts its siblings.
        Independent sections run to completion and publish; only a
        section whose join needs a file the producer did not freshly
        publish fails, with DependencyFailed naming the missing input.
        Joins are ``{join_name: [(dep, required_files), ...]}``; an
        empty ``required_files`` marks an optional enrichment input, so
        its producer failing degrades that input to the previously
        published copy (or absence, which the tools already handle)
        instead of failing the consumer. A producer that partially
        published still satisfies joins whose required files it did
        publish. Start dependents likewise start after a failed
        producer and fail on their own missing inputs if they truly
        cannot run, rather than being silently cancelled. Only the
        user cancel file stops the whole DAG. Node order is submission
        priority when slots are scarce: join targets are always
        submitted before the nodes waiting on them, so a bounded pool
        cannot deadlock on a blocked join.
        """
        names = [name for name, _, _, _ in nodes]
        done = {name: threading.Event() for name in names}
        errors = {}
        build = self.build
        # File-level readiness: producers signal generated files via
        # _signal_ready; a join entry (dep, files, "files") releases
        # as soon as those files exist in the producer's build tree,
        # and (dep, files, "files-optional") does the same but a
        # producer failure degrades instead of failing the consumer.
        # Plain (dep, files) entries keep node-level semantics.
        ready_events = {}
        ready_sources = {}
        ready_lock = threading.Lock()
        self.__dict__["_ready_files"] = (ready_events, ready_sources, ready_lock)

        def wait_for(joins):
            def wait(join):
                local = self.__dict__.setdefault("_local", threading.local())
                seeded = getattr(local, "ready_sources", None)
                if seeded is None:
                    seeded = local.ready_sources = {}
                for spec in joins.get(join, ()):
                    dep, required = spec[0], spec[1]
                    mode = spec[2] if len(spec) > 2 else "node"
                    if mode.startswith("files") and required:
                        # Wait for each file signal or producer end,
                        # whichever comes first per file.
                        for name in required:
                            while True:
                                with ready_lock:
                                    event = ready_events.setdefault(
                                        (dep, name), threading.Event()
                                    )
                                    source = ready_sources.get((dep, name))
                                if event.is_set() and source is not None:
                                    seeded[name] = source
                                    break
                                if done[dep].is_set():
                                    break
                                self.check_cancel()
                                event.wait(timeout=0.5)
                        if all(name in seeded for name in required):
                            continue
                        if mode == "files-optional":
                            continue
                    while not done[dep].wait(timeout=0.5):
                        self.check_cancel()
                    if dep in errors:
                        published = self._published_entries_for(dep)
                        missing = [name for name in required if name not in published]
                        if missing:
                            raise DependencyFailed(
                                f"{join} needs {', '.join(missing)} from the "
                                f"{dep} section, which failed: {errors[dep]}"
                            )
                        emit(
                            stage=self.stage,
                            message=(
                                f"The {dep} section failed, but "
                                + (
                                    "it published "
                                    + ", ".join(required)
                                    + f" for {join}"
                                    if required
                                    else f"{join} only uses it as optional input"
                                )
                                + "; continuing"
                            ),
                            progress=None,
                        )
                self.check_cancel()

            return wait

        def worker(name, joins, run):
            self.log = self.scratch / ("import-" + name + ".log")
            self.stage = name
            self.build = build
            local = self.__dict__.setdefault("_local", threading.local())
            local.node = name
            local.ready_sources = {}
            # Fresh abort stack: sibling section failures must not
            # cancel this section's subprocesses. Nested parallel
            # groups inside the section push their own scoped events.
            self._set_abort_stack(())
            try:
                self.check_cancel()
                run(wait_for(joins))
            except BaseException as error:  # noqa: BLE001 - re-raised below
                errors[name] = error
            finally:
                self._set_abort_stack(())
                done[name].set()

        pending = list(nodes)
        running = {}
        with concurrent.futures.ThreadPoolExecutor(
            # Every node gets a slot: blocked join waiters must not
            # starve later sections (base/object/fragment models)
            # behind idle waits. Sections are subprocess-bound; the
            # CPU budget cap still applies when set.
            max_workers=cache_key.capped_workers(len(nodes))
        ) as pool:
            while pending or running:
                for node in list(pending):
                    name, deps, joins, run = node
                    if all(done[dep].is_set() for dep in deps):
                        pending.remove(node)
                        running[pool.submit(worker, name, joins, run)] = name
                if not running:
                    break
                finished, _ = concurrent.futures.wait(
                    running, return_when=concurrent.futures.FIRST_COMPLETED
                )
                for future in finished:
                    del running[future]
        if errors:
            ordered = [errors[name] for name in names if name in errors]
            if self.user_cancelled():
                cancelled = [
                    error for error in ordered if isinstance(error, ImportCancelled)
                ]
                if cancelled:
                    raise cancelled[0]
            real = [
                error for error in ordered if not isinstance(error, ImportCancelled)
            ]
            if real:
                raise real[0]
            raise ordered[0]

    def _setup_nodes(self, extra, map_run, profiles=(), map_needed=True):
        """Setup sections as a dependency DAG alongside the map.

        True-input audit (generation, before the serialised publish):
        crafting (recipes from game TechData; icons from the game's
        aa/catalog.json atlas, not the map catalog), events/audio,
        aurora-models and the encyclopedia entries/images/prefab
        statistics read only game files and schema evidence, so they
        start with the map. Encyclopedia details join on metadata/
        tech-info (map), recipes and events. Planning dumps are
        game-only; its extract joins on overlay-sites (map) and
        events. Field-guide joins on encyclopedia prefab data,
        planning, recipes and metadata. Base-planner bundle preparation
        and generator models are game-only and start with the map; it
        joins on encyclopedia prefab data, crafting icons and Below
        Zero events before prefab/assembly work. Base/object models
        read published metadata/objects/catalog, so they start after
        the map. Fragment models start schema/EntTech work with the
        map and join on map/planning before reading their seeded
        metadata/catalog/planning snapshot. Unselected dependencies
        fall back to the previously published dataset, exactly as the
        serial order did.

        Join requirements name the files each consumer truly needs
        freshly published; a producer failure only fails consumers
        whose required files it did not publish. Optional inputs
        (base-planner prefab statistics/icons, planning story grants,
        field-guide recipe names/metadata types, fragment planning
        scan routes) degrade to the previously published copy instead
        of poisoning the consumer, matching how their tools already
        handle those inputs being absent.
        """
        # Exact catalogue parts map to generation nodes; grouped
        # nodes (encyclopedia/crafting/events/map) publish only the
        # exact parts in `extra` via thread-local setup_exact_ids.
        events_key = None
        if {"event-entries", "audio"} <= extra:
            events_key = "events"
        elif "event-entries" in extra:
            events_key = "event-entries"
        elif "audio" in extra:
            events_key = "audio"
        elif (
            self.profile.events_before_planning
            and extra & {"base-planner", "planning", "field-guide"}
            and not (self.output / "events.json").is_file()
        ):
            # Standalone Below Zero sections prepare event entries first;
            # keep that as an explicit node instead of a recursive call.
            events_key = "event-entries"
        present = {"map"} if map_needed else set()
        node_for = {
            "recipes": "crafting",
            "icons": "crafting",
            "encyclopedia-entries": "encyclopedia",
            "encyclopedia-images": "encyclopedia",
            "encyclopedia-details": "encyclopedia",
        }
        for key in extra:
            present.add(node_for.get(key, key))
        if events_key:
            present.add(events_key)

        def deps(*keys):
            return [key for key in keys if key in present]

        def join(*specs):
            # (producer, files[, mode]); empty files = optional node
            # join, "files" = release when the files are generated,
            # "files-optional" = same but producer failure degrades.
            return [
                (spec[0], tuple(spec[1]), *spec[2:])
                for spec in specs
                if spec[0] in present
            ]

        def addon(key, supplied_by=()):
            # Outputs the DAG guarantees before this section reads its
            # prerequisites: start dependencies have published before
            # it starts, join dependencies publish before its join.
            supplies = tuple(
                dict.fromkeys(
                    name
                    for producer in supplied_by
                    if producer
                    for name in sections.files(
                        producer,
                        self.profile,
                    )
                )
            )
            def run(wait, key=key, supplies=supplies):
                local = self.__dict__.setdefault("_local", threading.local())
                local.setup_exact_ids = set(extra)
                try:
                    return self._addon_in_isolation(
                        key,
                        wait_for=wait,
                        scheduled=True,
                        scheduled_supplies=supplies,
                    )
                finally:
                    local.setup_exact_ids = None

            return run

        nodes = [("map", [], {}, lambda wait: map_run())] if map_needed else []
        # Extra map profiles start once the core map publishes and
        # overlap the addon sections; see _profile_in_isolation for how
        # activation stays safe against concurrent publication.
        for option, textured in profiles:
            nodes.append(
                (
                    "profile-" + option["id"],
                    ["map"],
                    {},
                    lambda wait, option=option, textured=textured: (
                        self._profile_in_isolation(option, textured)
                    ),
                )
            )
        if "crafting" in present:
            nodes.append(("crafting", [], {}, addon("crafting")))
        if events_key:
            nodes.append((events_key, [], {}, addon(events_key)))
        if "encyclopedia" in present:
            nodes.append(
                (
                    "encyclopedia",
                    [],
                    {
                        "encyclopedia-details": join(
                            (
                                "map",
                                (
                                    "metadata.json",
                                    "tech-info.json",
                                    "overlay-sites.json",
                                ),
                                "files-optional",
                            ),
                            ("crafting", ("recipes.json",), "files-optional"),
                            (events_key, ("events.json",), "files-optional"),
                        )
                    },
                    addon(
                        "encyclopedia",
                        supplied_by=deps("map", "crafting", events_key),
                    ),
                )
            )
        if "base-planner" in present:
            # Longest tail section: submit early so it wins a pool slot
            # and hides bundle preparation behind terrain.
            nodes.append(
                (
                    "base-planner",
                    [],
                    {
                        "base-planner": join(
                            (
                                "encyclopedia",
                                ("encyclopedia-prefab-data.json",),
                                "files-optional",
                            ),
                            (
                                events_key,
                                ("events.json",),
                                "files"
                                if self.profile.events_before_planning
                                else "files-optional",
                            ),
                            (
                                "crafting",
                                ("crafting-icons.json", "crafting-icons"),
                                "files-optional",
                            ),
                        )
                    },
                    addon(
                        "base-planner",
                        supplied_by=deps(
                            "encyclopedia", events_key, "crafting"
                        ),
                    ),
                )
            )
        if "aurora-models" in present:
            nodes.append(("aurora-models", [], {}, addon("aurora-models")))
        if "planning" in present:
            nodes.append(
                (
                    "planning",
                    [],
                    {
                        "planning": join(
                            ("map", ("overlay-sites.json",), "files-optional"),
                            (events_key, ("events.json",), "files-optional"),
                        )
                    },
                    addon(
                        "planning", supplied_by=deps("map", events_key)
                    ),
                )
            )
        if "field-guide" in present:
            nodes.append(
                (
                    "field-guide",
                    [],
                    {
                        "field-guide": join(
                            (
                                "encyclopedia",
                                ("encyclopedia-prefab-data.json",),
                                "files",
                            ),
                            ("planning", ("planning.json",), "files"),
                            ("crafting", ("recipes.json",), "files-optional"),
                            ("map", ("metadata.json",), "files-optional"),
                        )
                    },
                    addon(
                        "field-guide",
                        supplied_by=deps(
                            "encyclopedia", "planning", "crafting", "map"
                        ),
                    ),
                )
            )
        for key in ("base-models", "object-models"):
            if key in present:
                nodes.append(
                    (
                        key,
                        deps("map"),
                        {},
                        addon(key, supplied_by=deps("map")),
                    )
                )
        if "fragment-models" in present:
            # Schema/EntTech work is game-only and starts with the
            # map; the extractor joins on map/planning, then reads a
            # metadata/catalog/planning snapshot seeded under the
            # publish lock, never the live published tree.
            nodes.append(
                (
                    "fragment-models",
                    [],
                    {
                        "fragment-models": join(
                            (
                                "map",
                                ("metadata.json", "catalog.json"),
                                "files",
                            ),
                            ("planning", ("planning.json",), "files-optional"),
                        )
                    },
                    addon(
                        "fragment-models",
                        supplied_by=deps("map", "planning"),
                    ),
                )
            )
        return nodes

    def execute_setup(self, identities, addons, textures=None):
        """Build core data once, then retain only the explicitly selected map variants.

        The first map also supplies the core terrain, avoiding another terrain extraction.
        Optional tab data uses the existing isolated section import path afterwards.
        """
        import map_profiles

        requested = set(filter(None, identities.split(",")))
        if not requested or requested - set(map_profiles.BY_ID):
            raise ValueError("Select at least one supported map import")
        textured = (
            requested if textures is None else set(filter(None, textures.split(",")))
        )
        # Textures alone still complete alone: their matching mesh
        # is auto-included instead of failing the selection.
        requested |= textured
        if not self.profile.scanner_terrain and any(
            map_profiles.BY_ID[name]["source"] != "full" for name in requested
        ):
            raise ValueError(
                f"Mini2 map imports are not available for {self.profile.label}; "
                "choose a Full Terrain map import."
            )
        extra = self._exact_setup_sections(addons)
        # Audio needs native files outside a copied Data folder. Fail before costly
        # terrain/model extraction when audio was explicitly requested.
        if "audio" in extra:
            self.tool("extract_event_audio.py", "--game", self.game, "--check-library")
            self._audio_library_checked = True
        # One union SchemaProbe pass for every selected section. Without it
        # each addon added its types and rescanned the whole assembly
        # (five runs on a full setup import); later schema() calls reuse
        # the recorded evidence. Map/crafting need the base evidence,
        # encyclopedia reference types, events/audio event types, and
        # planning/field-guide their rule types.
        schema_types = []
        if "planning" in extra or "field-guide" in extra:
            schema_types.append(PLANNING_TYPES)
        if "field-guide" in extra:
            schema_types.append(FIELD_GUIDE_TYPES)
        self.schema(
            events=bool(extra & {"event-entries", "audio"}),
            reference=bool(
                extra
                & {
                    "encyclopedia-entries",
                    "encyclopedia-images",
                    "encyclopedia-details",
                }
            ),
            types=",".join(schema_types) or None,
        )
        self._size_context = {
            "mode": "setup",
            "selected_options": sorted(extra),
            "selected_maps": [option["id"] for option in map_profiles.OPTIONS if option["id"] in requested],
            "selected_textures": sorted(textured),
        }
        choices = [o for o in map_profiles.OPTIONS if o["id"] in requested]
        first = choices[0]
        self.args.terrain_source = first["source"]
        self.args.terrain_resolution = first["raster_resolution"]
        self.args.mesh_detail = first["cell_metres"]
        self.args.tiled_mesh = True
        # Individual activation normally prunes evidence needed by subsequent setup steps.
        keep_work = self.args.keep_work
        self.args.keep_work = True

        def map_run():
            local = self.__dict__.setdefault("_local", threading.local())
            local.map_profile_id = first["id"]
            partial = None
            try:
                self.execute_addon(
                    "map", skip_textures=first["id"] not in textured
                )
            except PartialImport as error:
                # Successful map subparts already published. Stage the
                # saved profile too when its mesh inputs published;
                # a textures-only failure stages a mesh-only profile
                # and keeps the textures option marked failed.
                partial = error
                if not {"terrain", "world"} <= set(error.published):
                    raise
            # Stage the first saved profile from the map build tree, not
            # the published dataset: addon sections publish (and swap
            # the dataset) concurrently, while build/data is this
            # node's alone. Activation into map-imports is serialised
            # with addon publication so a swap cannot lose it.
            include_textures = first["id"] in textured and (
                partial is None or "terrain-colours" in partial.published
            )
            target = self.output / "map-imports" / first["id"]
            stage = getattr(self, "scratch", self.output.parent) / ("map-profile.ready-" + uuid.uuid4().hex)
            try:
                sections.ensure_dir(stage)
                for name in (*map_profiles.MAP_FILES, "mesh3d", "terrain-colours"):
                    if name == "terrain-colours" and not include_textures:
                        continue
                    source = self.build / "data" / name
                    if source.is_dir():
                        shutil.copytree(source, stage / name, copy_function=os.link)
                    elif source.is_file():
                        shutil.copy2(source, stage / name)
                fingerprint = hashlib.sha256(
                    (self.scratch / "source-fingerprint.json").read_bytes()
                ).hexdigest()
                map_profiles.describe(stage, first, fingerprint)
                self.check_cancel()
                with self.__dict__.setdefault("_publish_lock", threading.Lock()):
                    map_profiles.safe_tree(target)
                    map_profiles.activate(stage, target)
            except BaseException as error:
                if not self.user_cancelled():
                    for option in (
                        f"map:{first['id']}:mesh",
                        *(
                            (f"map:{first['id']}:textures",)
                            if first["id"] in textured
                            else ()
                        ),
                    ):
                        emit(
                            event="import-option-result",
                            stage="map",
                            option=option,
                            status="failed",
                            message=f"Failed Import: {option}",
                            detail=str(error)[:4096],
                        )
                raise
            finally:
                if stage.exists():
                    shutil.rmtree(stage)
            emit(
                event="import-option-result",
                stage="map",
                option=f"map:{first['id']}:mesh",
                status="succeeded",
                message=f"Imported map:{first['id']}:mesh",
            )
            if include_textures:
                emit(
                    event="import-option-result",
                    stage="map",
                    option=f"map:{first['id']}:textures",
                    status="succeeded",
                    message=f"Imported map:{first['id']}:textures",
                )
            if partial is not None:
                raise partial

        try:
            self._parallel_dag(
                self._setup_nodes(
                    extra,
                    map_run,
                    profiles=[
                        (option, option["id"] in textured)
                        for option in choices[1:]
                    ],
                )
            )
        finally:
            self.args.keep_work = keep_work
        if not keep_work:
            started = time.monotonic()
            sections.cleanup_import_work(
                self.scratch,
                self.build,
                logger=lambda message: emit(
                    stage="Finalising import", message=message, progress=None
                ),
            )
            self._timing().record(
                "tool", "Cleanup import work", time.monotonic() - started
            )
        emit(
            event="complete",
            stage="Setup complete",
            message="Selected Atlas imports are ready.",
            progress=1.0,
            output=str(self.output),
        )

    # Legacy grouped setup keys expand to exact catalogue parts;
    # advanced setup sends exact keys and nothing is added beyond
    # the visible selection.
    _SETUP_SECTION_ALIASES = {
        "encyclopedia": (
            "encyclopedia-entries",
            "encyclopedia-images",
            "encyclopedia-details",
        ),
        "crafting": ("recipes", "icons"),
        "events": ("event-entries", "audio"),
    }

    def _exact_setup_sections(self, addons):
        extra = set()
        for key in filter(None, (addons or "").split(",")):
            extra.update(self._SETUP_SECTION_ALIASES.get(key, (key,)))
        catalogue = {
            part["key"]: part
            for part in sections.CATALOG
            if self.profile.id in part.get("games", ["subnautica", "below-zero"])
            and part["key"] not in ("terrain", "mesh3d", "terrain-colours")
        }
        unknown = extra - set(catalogue)
        if unknown:
            raise ValueError(
                "Unknown setup data section: " + ", ".join(sorted(unknown))
            )
        if not self.profile.object_renders and extra & {
            "aurora-models", "base-models", "object-models",
        }:
            raise ValueError(
                f"Map Object Renders are not enabled for {self.profile.label}."
            )
        return extra

    def execute_setup_artifacts(self, spec, addons=""):
        """Full setup with modular map artifacts beside core sections.

        Core retains world and the other map sections; grids, mesh,
        palette and mapping publish only as artifacts, so the first
        selected map is never duplicated into core terrain files.
        Artifact generation overlaps the world catalog/extras inside
        the map node, and palette extraction overlaps terrain.
        """
        import map_artifacts

        spec = map_artifacts.parse_spec(spec, allow_empty=True)
        if spec["action"] == "delete":
            raise ValueError("Setup artifacts cannot use the delete action")
        scanner = bool(self.profile.scanner_terrain)
        map_artifacts.migrate(self.output)
        planned = map_artifacts.plan(self.output, spec, scanner=scanner, allow_empty=True)
        extra = self._exact_setup_sections(addons)
        if "audio" in extra:
            self.tool(
                "extract_event_audio.py", "--game", self.game,
                "--check-library",
            )
            self._audio_library_checked = True
        schema_types = []
        if "planning" in extra or "field-guide" in extra:
            schema_types.append(PLANNING_TYPES)
        if "field-guide" in extra:
            schema_types.append(FIELD_GUIDE_TYPES)
        self.schema(
            events=bool(extra & {"event-entries", "audio"}),
            reference=bool(
                extra
                & {
                    "encyclopedia-entries",
                    "encyclopedia-images",
                    "encyclopedia-details",
                }
            ),
            types=",".join(schema_types) or None,
        )
        selected_ids = [
            option["id"] for option in map_artifacts.OPTIONS
            if any(
                entry["id"] == option["id"] for entry in spec["artifacts"]
            )
        ]
        textured_ids = [
            entry["id"] for entry in spec["artifacts"]
            if entry["kind"] == "mapping"
        ]
        self._size_context = {
            "mode": "setup",
            "selected_options": sorted(extra),
            "selected_maps": selected_ids,
            "selected_textures": textured_ids,
            "selected_artifacts": [
                map_artifacts.result_key(e["kind"], e["id"])
                for e in spec["artifacts"]
            ],
        }
        first = next(
            (
                map_artifacts.BY_ID[entry["id"]]
                for entry in spec["artifacts"]
                if entry["id"] in map_artifacts.BY_ID
            ),
            map_artifacts.BY_ID["full-1m"],
        )
        self.args.terrain_source = first["source"]
        self.args.terrain_resolution = first["raster_resolution"]
        self.args.mesh_detail = first["cell_metres"]
        self.args.tiled_mesh = True
        keep_work = self.args.keep_work
        self.args.keep_work = True

        def map_run():
            local = self.__dict__.setdefault("_local", threading.local())
            local.artifact_spec = spec
            local.artifact_plan = planned
            local.artifact_failed = []
            local.setup_exact_ids = set(extra)
            try:
                self.execute_addon("map", skip_textures=True)
            finally:
                local.artifact_spec = None
                local.artifact_plan = None
                local.setup_exact_ids = None

        map_needed = bool(spec["artifacts"]) or bool(
            extra
            & {
                "world", "item-data", "sites", "world_features",
                "lifepod", "aurora", "sea-treader", "vehicle-bay",
            }
        )
        setup_error = None
        try:
            self._parallel_dag(
                self._setup_nodes(
                    extra, map_run, profiles=[], map_needed=map_needed
                )
            )
        except BaseException as error:  # noqa: BLE001 - re-raised below
            setup_error = error
        finally:
            self.args.keep_work = keep_work
            # Grid artifacts were generated from pre-catalog seed
            # metadata while core catalog augmentation appended
            # entity types. Once setup publishing has settled,
            # synchronise compatible grids from published core so
            # their metadata matches except raster dimensions.
            # Runtime also repairs prefix metadata, so a sync
            # failure must not mask the setup outcome.
            try:
                map_artifacts.sync_grid_metadata(
                    self.output,
                    lock=self.__dict__.setdefault(
                        "_publish_lock", threading.Lock()
                    ),
                )
            except Exception as error:  # noqa: BLE001 - reported, not fatal
                emit(
                    stage="Finalising import",
                    message=(
                        "Grid metadata synchronisation failed; "
                        f"runtime repair will be used: {error}"
                    ),
                    progress=None,
                )
        if setup_error is not None:
            raise setup_error
        if not keep_work:
            started = time.monotonic()
            sections.cleanup_import_work(
                self.scratch,
                self.build,
                logger=lambda message: emit(
                    stage="Finalising import", message=message, progress=None
                ),
            )
            self._timing().record(
                "tool", "Cleanup import work", time.monotonic() - started
            )
        emit(
            event="complete",
            stage="Setup complete",
            message="Selected Atlas imports are ready.",
            progress=1.0,
            output=str(self.output),
        )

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

        def worker(name, run):
            self.log = self.scratch / ("import-" + name + ".log")
            self.stage = name
            self.build = build
            local = self.__dict__.setdefault("_local", threading.local())
            local.node = parent_node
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

    def execute(self):
        preparation_started = time.monotonic()
        self.step("Validating tools and game files")
        self.run([self.args.dotnet, "--info"])
        # One union SchemaProbe pass serves events, reference, planning and
        # field-guide stages; later schema() calls reuse the evidence.
        self.schema(
            events=True,
            reference=True,
            types=PLANNING_TYPES + "," + FIELD_GUIDE_TYPES,
        )
        self.tool("extract_event_audio.py", "--game", self.game, "--check-library")
        preparation = time.monotonic() - preparation_started
        self._timing().record("stage", "Preparation", preparation)
        emit(
            stage="Preparation",
            message=f"Finished Preparation stage in {format_duration(preparation)}",
            progress=None,
        )
        def map_stage():
            # Material extraction overlaps terrain/catalog inside map_data
            # and mesh sampling starts when terrain finishes, not at the
            # whole-map join. A full import publishes one complete
            # dataset, so any branch failure still fails the stage here;
            # partial branch publication is for section/setup imports.
            outcome = self.map_data(textures=True, sample=True)
            if outcome["failures"]:
                raise next(iter(outcome["failures"].values()))

        map_entries = [
            name
            for part in sections.selected("map", self.profile)
            if part["key"] not in ("aurora-models", "base-models", "object-models")
            for name in part["files"]
        ] + ["extraction-report.json"]
        # Independent stages overlap; reference/planning/base-planner read
        # encyclopedia/recipes/events/map outputs, field-guide reads the
        # assembled context, so those form later groups.
        self.parallel_stages(
            [
                (
                    "map",
                    lambda: self.cached_stage(
                        "map",
                        map_stage,
                        extra={
                            "terrain_source": getattr(
                                self.args, "terrain_source", "mini2"
                            ),
                            "terrain_resolution": getattr(
                                self.args, "terrain_resolution", 2048
                            ),
                            "mesh_detail": getattr(self.args, "mesh_detail", None),
                            "tiled_mesh": getattr(self.args, "tiled_mesh", False),
                        },
                        entries=map_entries,
                    ),
                ),
                (
                    "encyclopedia",
                    lambda: self.cached_stage(
                        "encyclopedia",
                        self.encyclopedia,
                        entries=["encyclopedia.json", "encyclopedia-images"],
                    ),
                ),
                (
                    "recipes",
                    lambda: self.cached_stage(
                        "recipes",
                        self.recipes,
                        entries=[
                            "recipes.json",
                            "crafting-icons",
                            "crafting-icons.json",
                        ],
                    ),
                ),
                (
                    "events",
                    lambda: self.cached_stage(
                        "events",
                        self.events,
                        entries=["events.json", "event-audio", "event-audio.json"],
                    ),
                ),
            ]
        )
        self.parallel_stages(
            [
                (
                    "base-planner",
                    lambda: self.cached_stage(
                        "base-planner",
                        self.base_planner,
                        entries=["base-planner.json", "base-planner-models"],
                    ),
                ),
                (
                    "encyclopedia-reference",
                    lambda: self.cached_stage(
                        "encyclopedia-reference",
                        self.encyclopedia_reference,
                        entries=[
                            "encyclopedia-details.json",
                            "encyclopedia-prefab-data.json",
                        ],
                    ),
                ),
                (
                    "planning",
                    lambda: self.cached_stage(
                        "planning", self.planning, entries=["planning.json", "commands.json"]
                    ),
                ),
            ]
        )
        self.cached_stage(
            "field-guide", self.field_guide, entries=["field-guide.json"]
        )
        finalisation_started = time.monotonic()
        self.step("Validating complete dataset")
        # Same validators as the addon publish path, run concurrently:
        # a full import must not skip base-planner validation (empty
        # rules, missing models) just because it generated everything.
        validators = [
            ("dataset", lambda: validate_data(self.build / "data")),
            (
                "encyclopedia reference",
                lambda: validate_reference_data(self.build / "data"),
            ),
            ("base planner", lambda: validate_base_planner(self.build / "data")),
        ]
        errors = {}
        results = {}
        with concurrent.futures.ThreadPoolExecutor(
            max_workers=len(validators)
        ) as pool:
            futures = {pool.submit(validate): name for name, validate in validators}
            for future in concurrent.futures.as_completed(futures):
                try:
                    results[futures[future]] = future.result()
                except BaseException as error:  # noqa: BLE001 - re-raised below
                    errors[futures[future]] = error
        for name, _ in validators:
            if name in errors:
                raise errors[name]
        counts = results["dataset"]
        self.check_cancel()
        self.step("Activating local data cache")
        self.publish(counts, validated=True)
        finalisation = time.monotonic() - finalisation_started
        self._timing().record("stage", "Validation and publication", finalisation)
        emit(
            stage="Finalising import",
            message=(
                "Finished Validation and publication stage in "
                + format_duration(finalisation)
            ),
            progress=None,
        )
        emit(
            event="complete",
            stage="Complete",
            message="Atlas data is ready.",
            progress=1.0,
            output=str(self.output),
            counts=counts,
        )

    def map_data(self, textures=False, sample=False, artifact_spec=None, selected=None):
        """Build the map with terrain overlapped against independent work.

        Serial head (_world_decode) produces everything terrain needs:
        metadata.json (origin/slot_biomes), slots.bin and cave-batches.json.
        The biome grid is then resized once and metadata snapshotted, so
        the branches below touch disjoint outputs:

        - terrain (rasterize): depth/cave rasters, mesh3d, small caves;
          reads only the snapshot, slots/cave-batches and game terrain.
        - world catalog (_world_catalog + world_features): overlay sites,
          tech info, ion cubes, capabilities, identifiers, catalog and
          world-features; the only branch rewriting metadata/objects.
        - extras (Subnautica): start mask, Aurora shape/hazards, routes;
          game bundles in, disjoint data files out, no metadata reads.
        - materials (textures=True): terrain-colour palette extraction,
          game inputs only. With sample=True the terrain branch then
          samples materials onto the finished mesh as soon as the
          palette is ready, overlapping the catalog/extras tail instead
          of waiting for the whole-map join; sampling reads the metadata
          snapshot (origin only), never the file catalog rewrites.

        Branches are failure-isolated: one branch failing does not
        abort its siblings, because their outputs are disjoint and
        independently publishable (a terrain helper failure must not
        discard a finished world catalog, and vice versa). Returns
        ``{"sampled": bool, "failures": {branch_or_part: error}}``;
        the caller publishes the successful branches' parts, preserves
        the previous data for the failed parts, and only then reports
        the map section as failed. Extras failures are keyed by part
        (lifepod/aurora/sea-treader/vehicle-bay) and a sampling failure
        by terrain-colours, so one extra failing does not discard the
        others and a sampling failure does not discard the mesh.

        Shared state is already parallel-safe: stage/log/build are
        thread-local, emit/script-progress/timing are lock-guarded, the
        export cache is lock-guarded in-process (tool processes already
        shared its on-disk root across parallel stages), and env spawns
        copy under a lock. Branch order within each branch is unchanged,
        so outputs are deterministic and identical to the serial order.
        """
        self._world_decode()
        width = getattr(self.args, "terrain_resolution", 2048)
        seed_dir = None
        if artifact_spec is not None:
            # Modular setup: core retains world/other sections only.
            # Snapshot the world seed at native width before resizing
            # core metadata; each grid artifact resizes its own copy,
            # and no grid/mesh/textures duplicate into the core tree.
            import map_artifacts

            seed_dir = self.build / "work" / (
                "artifact-seed-" + uuid.uuid4().hex
            )
            sections.ensure_dir(seed_dir, parents=True)
            for name in map_artifacts.SEED_FILES:
                sections.copy_file(self.build / "data" / name, seed_dir / name)
            existing_width = sections.read(
                self.output, "metadata.json", {}
            ).get("width")
            if existing_width in (1024, 2048, 4096):
                width = existing_width
        self.resize_world(width)
        snapshot = self.build / "work/terrain-metadata.json"
        sections.ensure_dir(snapshot.parent, parents=True, exist_ok=True)
        shutil.copy2(self.build / "data/metadata.json", snapshot)

        failures = {}
        failures_lock = threading.Lock()

        def record(name, error):
            with failures_lock:
                failures[name] = error

        def catalog():
            # World-features needs only augmented metadata/objects, so it
            # overlaps the capabilities/identifiers tail inside.
            self._world_catalog(world_features=True)

        def extras():
            # Each extra owns disjoint files; isolate them from each
            # other as well as from terrain/catalog. Exact setup
            # generates only selected extras.
            for part_ids, run in (
                (("lifepod",), self.spawn_area),
                (("aurora",), self.aurora),
                (("sea-treader", "vehicle-bay"), self.routes),
            ):
                if selected is not None and not set(part_ids) & selected:
                    continue
                try:
                    run()
                except BaseException as error:  # noqa: BLE001 - recorded
                    if self.user_cancelled():
                        raise
                    for part_id in part_ids:
                        record(part_id, error)

        materials_ready = threading.Event()
        materials_error = []

        def materials():
            try:
                self.terrain_colour_materials()
            except BaseException as error:  # noqa: BLE001 - recorded
                materials_error.append(error)
                raise
            finally:
                # Wake the terrain branch even on failure; it must not
                # sample into a failed palette.
                materials_ready.set()

        sampled = []

        def terrain():
            if artifact_spec is not None:
                import map_artifacts

                outcome = map_artifacts.execute(
                    self,
                    artifact_spec,
                    seed_dir=seed_dir,
                    palette_event=materials_ready if textures else None,
                    palette_errors=materials_error,
                )
                if any(
                    key.startswith("map-artifact:mapping:")
                    for key in outcome["succeeded"]
                ):
                    sampled.append(True)
                if outcome["failed"]:
                    record(
                        "map-artifacts",
                        RuntimeError(
                            "Map artifacts invalidated: "
                            + ", ".join(sorted(outcome["failed"]))
                        ),
                    )
                return
            self.rasterize(metadata_snapshot=snapshot)
            if sample and textures:
                materials_ready.wait()
                self.check_cancel()
                if materials_error:
                    record("terrain-colours", materials_error[0])
                    return
                try:
                    self.terrain_colours(
                        self.build / "data",
                        materials_ready=True,
                        metadata=snapshot,
                    )
                except BaseException as error:  # noqa: BLE001 - recorded
                    if self.user_cancelled():
                        raise
                    record("terrain-colours", error)
                    return
                sampled.append(True)

        branches = [("map-terrain", terrain)]
        if selected is None or selected & {
            "world", "sites", "item-data", "world_features",
        }:
            branches.append(("map-world", catalog))
        if self.profile.map_extras and (
            selected is None
            or selected & {"lifepod", "aurora", "sea-treader", "vehicle-bay"}
        ):
            branches.append(("map-extras", extras))
        if textures:
            branches.append(("map-materials", materials))
        emit(
            stage=self.stage,
            message=(
                "Extracting terrain alongside "
                + ", ".join(name.removeprefix("map-") for name, _ in branches[1:])
            ),
            progress=None,
        )
        branch_errors = self.parallel_stages(branches, collect_errors=True)
        for name, error in branch_errors.items():
            # Extras record per-part failures themselves and only raise
            # on user cancel, which collect_errors already re-raised.
            if name != "map-extras":
                record(name, error)
        # Catalog rewrites preserve width/height but reformat metadata;
        # re-asserting the resize restores the exact serial byte layout
        # (and final grid size) after the join. Only when the catalog
        # branch actually rewrote metadata: after a catalog failure the
        # build metadata is the unaugmented decode output and must not
        # be published over the previous augmented copy.
        if "map-world" not in failures:
            self.resize_world(width)
        return {"sampled": bool(sampled), "failures": failures}

    def world_data(self):
        """Standalone world/catalog rebuild (no terrain): serial, as before."""
        self._world_decode()
        self._world_catalog()
        old = sections.read(self.output, "metadata.json", {})
        width = old.get("width")
        terrain = self.output / "depth-surface.bin"
        if width not in (1024, 2048, 4096) and terrain.is_file():
            width = math.isqrt(terrain.stat().st_size // 4)
        if width in (1024, 2048, 4096):
            self.resize_world(width)

    def _world_decode(self):
        """Prerequisites shared by terrain and catalog: profile, resources,
        placements/slots/biomes/metadata, cave batches."""
        self.world_profile()
        self.step("Exporting world definitions")
        self.prepare_resources()
        self.step("Decoding placements and spawn slots")
        self.tool("extract_world.py", self.game)
        self.tool("extract_cave_batches.py", self.game)

    def _world_catalog(self, world_features=False):
        """Overlay/tech/ion/capabilities/catalog; rewrites metadata/objects.

        Dependency audit: the scanner dump, overlay/capability/ion/
        drillable prefab dumps read only game files and decoded
        metadata, so they overlap. Overlay extraction needs the poi
        dumps; augment rewrites metadata/objects from overlay sites, so
        tech-info (which reads metadata types and every dump root) waits
        for augment plus the second capability pass. Ion augment
        rewrites tech-info and may add a metadata type, so capabilities
        (reads tech-info scanner records), identifiers and
        world-features (read metadata/objects) wait for it, then run
        concurrently: disjoint outputs. Catalog reads capabilities.
        """
        def scanner():
            self.step("Reading scanner metadata")
            self.asset(
                self.reference_main(),
                self.build / "work/main-scene",
                "-m",
                "dump",
                "-t",
                "monoBehaviour",
                # Identical to the events/planning main dump, so one
                # cached export serves every PDAData consumer.
                "--filter-by-name",
                MAIN_SCENE_DUMP_FILTER,
                "-g",
                "none",
                "-f",
                "assetName_pathID",
                "--export-asset-list",
                "xml",
            )
            self.select_pda(self.build / "work/main-scene")

        def prefabs():
            self.step("Reading nested PDA, databox and tablet prefabs")
            self.prepare_prefabs()

        self.parallel_stages(
            [("catalog-scanner", scanner), ("catalog-prefabs", prefabs)]
        )
        self.step("Reading nested prefab objects")
        self.tool(
            "prepare_placeholder_census.py",
            self.game,
            "--assetstudio",
            self.args.assetstudio,
        )
        self.tool("extract_overlay_sites.py", self.game)
        self._signal_ready("overlay-sites.json")
        self.tool("augment_object_catalog.py", self.game)
        self.tool("augment_placeholder_objects.py", self.game)
        self.step("Reading prefab pickup, interaction and item properties")
        self.prepare_stats()
        self.step("Generating item statistics")
        self.tool("extract_tech_info.py")
        self._signal_ready("tech-info.json")
        if self.profile.ion_cube_augmentation:
            self.step("Recovering nested ion cubes")
            self.tool("augment_ion_cubes.py", self.game)
            # Ion augment may add a metadata type and rewrites
            # tech-info; re-signal both so file joins seed finals.
            self._signal_ready("tech-info.json", "metadata.json")
        else:
            self._signal_ready("metadata.json")

        def capabilities():
            self.step("Generating shared capability filters")
            self.tool("extract_object_capabilities.py")

        def identifiers():
            self.step("Generating object names and catalog")
            self.tool("build_entity_identifiers.py")

        tail = [
            ("catalog-capability-filters", capabilities),
            ("catalog-identifiers", identifiers),
        ]
        if world_features:
            tail.append(("catalog-world-features", self.world_features))
        self.parallel_stages(tail)
        self.tool("build_catalog.py")
        self._signal_ready("catalog.json", "metadata.json")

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
        self.tool(
            "extract_startmask.py",
            next((self.build / "work/start-texture").rglob("RandomStart.png")),
        )

    def base_planner(self):
        self.step("Reading Habitat Builder catalog, rules and models")
        local = self.__dict__.setdefault("_local", threading.local())
        wait = getattr(local, "wait_for", None)
        waiter = None
        wait_error = []
        extra = []
        data = self.output
        join_abort = threading.Event()
        if wait is not None:
            # Scheduled setup: the tool does its game-only bundle and
            # generator work first, then blocks on the wait file while
            # this thread joins on encyclopedia/crafting/events and
            # seeds their published outputs into the isolated build.
            data = self.build / "data"
            wait_file = self.build / "work/base-planner.join"
            sections.ensure_dir(wait_file.parent, parents=True, exist_ok=True)
            wait_file.unlink(missing_ok=True)
            build = self.build
            log = self.log

            def join():
                local.build = build
                local.log = log
                local.stage = "base-planner"
                local.node = "base-planner"
                local.ready_sources = {}
                local.wait_for = wait
                local.abort_stack = ()
                try:
                    self._await_dependencies("base-planner")
                except BaseException as error:  # noqa: BLE001 - re-raised below
                    wait_error.append(error)
                    # A required dependency failed: stop the extractor
                    # now instead of letting it finish minutes of
                    # assembly work that can never publish. Optional
                    # dependency failures do not reach here; the join
                    # only raises for genuinely missing inputs.
                    join_abort.set()
                finally:
                    wait_file.touch()

            waiter = threading.Thread(target=join, daemon=True)
            waiter.start()
            extra = ["--wait-file", wait_file]
        parent_stack = self._abort_stack()
        self._set_abort_stack((*parent_stack, join_abort))
        try:
            self.tool(
                "extract_base_planner.py",
                "--game",
                self.game,
                "--data",
                data,
                "--output",
                self.build / "data",
                "--work",
                self.build / "work/base-planner",
                "--assetstudio",
                self.args.assetstudio,
                "--dotnet",
                self.args.dotnet,
                "--schema-probe",
                self.schema_probe_path(),
                *extra,
                *(
                    [
                        "--events",
                        self.build / "data/events.json"
                        if wait is not None
                        or (self.build / "data/events.json").is_file()
                        else self.output / "events.json",
                    ]
                    if self.profile.events_before_planning
                    else []
                ),
            )
        except ImportCancelled:
            if waiter is not None:
                waiter.join()
            if wait_error and not self.user_cancelled():
                raise wait_error[0]
            raise
        finally:
            self._set_abort_stack(parent_stack)
            if waiter is not None:
                waiter.join()
        if wait_error:
            raise wait_error[0]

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

    def base_models(self):
        self.step("Importing placed Alien and Degasi base models")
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
        self._await_dependencies("fragment-models")
        # Consistent snapshot under the publish lock: sibling sections
        # may swap the whole output tree, and the extractor must not
        # read a mixed old/new planning+metadata+catalog set from it.
        with self.__dict__.setdefault("_publish_lock", threading.Lock()):
            current = getattr(
                self.__dict__.setdefault("_local", threading.local()),
                "current_ids",
                set(),
            )
            generated = set()
            if "planning" in current:
                generated.add("planning.json")
            if current & {"world", "map"}:
                generated.update(("metadata.json", "catalog.json"))
            for name in ("metadata.json", "catalog.json", "planning.json"):
                if name in generated:
                    continue
                source = self.output / name
                target = self.build / "data" / name
                if source.is_file():
                    sections.copy_file(source, target)
                elif target.exists():
                    target.unlink()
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
        )
        index = sections.read(
            self.build / "data/fragment-models", "index.json", {}
        )
        warnings = index.get("provenance", {}).get("warnings", [])
        catalog_failed = not index.get("models") and any(
            isinstance(warning, str)
            and warning.startswith("Addressables catalog unavailable")
            for warning in warnings
        )
        emit(
            event="import-option-result",
            stage="fragment-models",
            option="fragment-models",
            status="failed" if catalog_failed else "succeeded",
            message=(
                "Failed Import: fragment-models"
                if catalog_failed
                else "Imported fragment-models"
            ),
            detail="; ".join(warnings)[:4096] if catalog_failed else "",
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
        )

    def aurora(self):
        self.step("Reading Aurora scene geometry")
        aurora = self.bundle("aurora.unity_")
        # Only the types the two consumers read: extract_aurora_shape uses
        # Transform/MeshFilter scene records; extract_aurora_hazards adds
        # GameObject (Aurora/RadiationOffset/RadiationDamage) and the named
        # MonoBehaviours (LeakingRadiation, DamagePlayerInRadius,
        # PlayerDistanceTracker, PrefabSpawn*). A name filter cannot be
        # combined here: it would also drop the Transform/MeshFilter
        # records, whose names are GameObject names. "-t all" dumped
        # ~14.8k assets (meshes, textures, materials, ...) for these.
        # Deliberately not merged with event_audio's aurora dump: that one
        # uses assetName_pathID naming without MeshFilter or assets.xml,
        # runs in a parallel stage (so a cold cache would still export
        # twice), and its consumer scans every text file, where extra
        # MeshFilter dumps named after GameObjects could be mistaken for
        # components. --load-all stays: hazards needs the sharedAssets
        # RadiationDamage GameObject.
        self.asset(
            aurora,
            self.build / "work/aurora-dump",
            "-m",
            "dump",
            "--load-all",
            "-t",
            "monoBehaviour,gameObject,transform,meshFilter",
            "--export-asset-list",
            "xml",
            "-g",
            "none",
        )
        self.asset(
            aurora,
            self.build / "work/aurora-all-meshes",
            "-t",
            "mesh",
            "--filter-by-name",
            "^starship_(crashed|exploded_)|^hull$",
            "--filter-with-regex",
            "-f",
            "assetName_pathID",
            "-g",
            "none",
        )
        self.step("Generating Aurora silhouettes and hazards")
        self.tool(
            "extract_aurora_shape.py",
            "--dump",
            "work/aurora-dump",
            "--meshes",
            "work/aurora-all-meshes",
            "--extra-meshes",
            "work/aurora-all-meshes",
            "--bundle",
            aurora,
        )
        self.tool(
            "extract_aurora_hazards.py",
            "--dump",
            "work/aurora-dump",
            "--game",
            self.game,
        )

    def routes(self):
        self.step("Reading Sea Treader paths")
        self.asset(
            self.bundle("seatreader.prefab_"),
            self.build / "work/routes-source",
            "-m",
            "dump",
            "-t",
            "monoBehaviour",
            "--export-asset-list",
            "xml",
        )
        self.step("Reading Vehicle Bay placement mask")
        constructor = self.bundle("constructor.prefab_")
        # Keep the same-size display artwork out of the mask export entirely.
        self.asset(
            constructor,
            self.build / "work/mvb-source",
            "-t",
            "monoBehaviour",
            "--export-asset-list",
            "xml",
            "-g",
            "none",
        )
        self.asset(
            constructor,
            self.build / "work/mvb-mask",
            "-t",
            "tex2d",
            "--filter-by-name",
            "ValidConstructorPlacementMask",
            "--export-asset-list",
            "xml",
            "-g",
            "none",
        )
        self.asset(
            constructor,
            self.build / "work/mvb-dump",
            "-m",
            "dump",
            "--load-all",
            "--export-asset-list",
            "xml",
            "-g",
            "none",
        )
        self.tool("extract_routes_placement.py", "--game", self.game)

    def publish(self, counts, validated=False):
        self.finalising("Copying completed datasets", 0.0)
        ready = getattr(self, "scratch", self.output.parent) / (self.output.name + ".ready-" + uuid.uuid4().hex)
        sections.ensure_dir(ready)
        names = REQUIRED_FILES + [
            "mesh3d",
            "terrain-colours",
            "encyclopedia.json",
            "encyclopedia-images",
            "encyclopedia-details.json",
            "encyclopedia-prefab-data.json",
            "world-features.json",
            "recipes.json",
            "events.json",
            "planning.json",
            "commands.json",
            "field-guide.json",
            "base-planner.json",
            "base-planner-models",
            "crafting-icons.json",
            "event-audio.json",
            "crafting-icons",
            "event-audio",
        ]
        names = [name for name in names if (self.build / "data" / name).exists()]
        stats = {}

        def stage():
            def copied(fraction, detail):
                self.check_cancel()
                self.finalising("Copying " + detail, 0.4 * fraction)

            return sections.stage_owned(
                ready,
                [{"key": "all", "source": self.build / "data", "owned": names}],
                copied,
                stats=stats,
            )

        known = self._publish_phase("stage owned data", stage)
        self.finalising("Calculating file checksums", 0.4)
        previous = sections.read(self.output, "manifest.json", {}) or {}

        def checksum():
            def hashed(fraction, name):
                self.check_cancel()
                self.finalising("Checking " + name, 0.4 + 0.35 * fraction)

            return sections.staged_hashes(
                ready,
                self.output,
                previous.get("files", {}),
                hashed,
                known=known,
                retained={},
                owned=names,
            )

        files = self._publish_phase("checksums", checksum)
        manifest = {
            "schema_version": SCHEMA_VERSION,
            "created_unix": int(time.time()),
            "source_game": str(self.game),
            "game_id": self.profile.id,
            "source_assembly_sha256": hashlib.sha256(
                (self.game / "Managed/Assembly-CSharp.dll").read_bytes()
            ).hexdigest(),
            "counts": counts,
            "files": files,
            "terrain": {
                "resolution": getattr(self.args, "terrain_resolution", 2048),
                "pixel_metres": 4096 / getattr(self.args, "terrain_resolution", 2048),
                "source": (
                    "CompiledOctreesCache/LOD0"
                    if getattr(self.args, "terrain_source", "mini2") == "full"
                    else "WorldMeshes/Mini2"
                ),
            },
            "limitations": [
                "Generated from the selected installed game; not a live-save simulation.",
                "Named small-cave boundaries outside authored batch regions use documented mesh/slot sampling.",
                "Nested authored initial objects are recovered; arbitrary runtime-generated loot is not treated as fixed locations.",
            ],
        }
        (ready / "manifest.json").write_text(
            json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
        )
        self.finalising("Validating imported data", 0.75)
        # execute() already validated this exact tree; hardlinked staging
        # cannot differ, so only terrain colours (not covered there) recheck.
        if not validated:
            validate_data(ready)
            validate_reference_data(ready)
            if (ready / "base-planner.json").is_file():
                validate_base_planner(ready)
        if (ready / "terrain-colours").is_dir():
            validate_terrain_colours(ready)
        self.activate(ready)

    def activate(self, ready):
        self.finalising("Activating imported data", 0.85)
        # Core refreshes keep independently saved maps; profile
        # activation never enters this path. Profiles are validated,
        # then renamed into the ready tree by activate_tree instead
        # of being hardlink-cloned on every publish.
        profiles = self.output / "map-imports"
        if profiles.is_dir() and not (ready / "map-imports").exists():
            from map_profiles import safe_tree

            safe_tree(profiles)

        def log(message):
            emit(stage="Finalising import", message=message, progress=None)

        result = sections.activate_tree(ready, self.output, logger=log, backup_root=getattr(self, "scratch", None))
        if result["deferred"]:
            self.finalising(
                "Previous data version queued for background removal", 0.87
            )
        self.finalising("Cleaning up temporary import files", 0.9)
        if not self.args.keep_work:
            started = time.monotonic()
            sections.cleanup_import_work(self.scratch, self.build, logger=log)
            duration = time.monotonic() - started
            self._timing().record("tool", "Cleanup import work", duration)
            log(f"Cleanup of temporary import files queued in {format_duration(duration)}")
        self.finalising("Imported data is ready", 0.99)


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--terrain-source", choices=["mini2", "full"], default="full")
    p.add_argument(
        "--terrain-workers",
        type=int,
        choices=range(1, 9),
        default=terrain_worker_default(),
    )
    p.add_argument("--terrain-probe", type=Path)
    p.add_argument(
        "--terrain-resolution", type=int, choices=[1024, 2048, 4096], default=4096
    )
    p.add_argument("--game", type=Path)
    p.add_argument("--game-id", choices=["subnautica", "below-zero"])
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--tool-config", type=Path)
    p.add_argument("--assetstudio", type=Path)
    p.add_argument("--dotnet")
    p.add_argument("--schema-probe", type=Path)
    p.add_argument("--rasterizers", type=Path)
    p.add_argument("--cancel-file", type=Path)
    p.add_argument("--scratch", type=Path, help="Import work folder (inside the Atlas data directory)")
    p.add_argument("--keep-work", action="store_true")
    mode = p.add_mutually_exclusive_group()
    mode.add_argument(
        "--encyclopedia-only",
        action="store_true",
        help="Add PDA encyclopedia to an existing map cache without rebuilding terrain",
    )
    mode.add_argument(
        "--crafting-only",
        action="store_true",
        help="Import crafting recipes without rebuilding the map",
    )
    mode.add_argument(
        "--events-only",
        action="store_true",
        help="Import radio and event records without rebuilding the map",
    )
    mode.add_argument(
        "--section",
        choices=[p["key"] for p in sections.CATALOG] + list(sections.GROUPS),
    )
    p.add_argument("--setup-maps")
    p.add_argument("--setup-textures")
    p.add_argument("--setup-sections", default="")
    p.add_argument(
        "--map-artifacts",
        help='JSON spec: {"action":"import|reimport|delete",'
        '"artifacts":[{"kind":"grids|mesh|palette|mapping",'
        '"id":"full-1m"}],"regenerate_dependents":true}',
    )
    p.add_argument(
        "--setup-artifacts",
        help="JSON map artifact spec imported beside --setup-sections",
    )
    p.add_argument("--map-profile")
    p.add_argument("--profile-part", choices=["mesh", "textures", "all"], default="all")
    p.add_argument(
        "--profile-action", choices=["import", "reimport", "delete"], default="import"
    )
    p.add_argument("--list", action="store_true")
    p.add_argument("--list-artifacts", action="store_true")
    a = p.parse_args(argv)
    if a.list_artifacts:
        import map_artifacts

        print(json.dumps(map_artifacts.status(a.output)))
        return 0
    if a.list:
        import map_profiles

        print(json.dumps(map_profiles.status(a.output)))
        return 0
    if a.map_artifacts:
        import map_artifacts

        spec = map_artifacts.parse_spec(a.map_artifacts)
        if spec["action"] == "delete":
            map_artifacts.delete_artifacts(a.output, spec, emit=emit)
            emit(event="complete", stage="Map artifacts deleted")
            return 0
        # Script-progress/scratch naming still key off the legacy
        # selection fields; dispatch below checks the artifact spec
        # first, so these never select the legacy path.
        ids = [
            entry["id"] for entry in spec["artifacts"]
            if entry["id"] in map_artifacts.BY_ID
        ]
        a.map_profile = ids[0] if len(set(ids)) == 1 else "all"
    if a.setup_artifacts:
        import map_artifacts

        spec = map_artifacts.parse_spec(a.setup_artifacts, allow_empty=True)
        ids = [
            entry["id"] for entry in spec["artifacts"]
            if entry["id"] in map_artifacts.BY_ID
        ]
        a.setup_maps = ",".join(dict.fromkeys(ids)) or "full-1m"
        a.setup_textures = ",".join(
            entry["id"] for entry in spec["artifacts"]
            if entry["kind"] == "mapping"
        )
    if a.map_profile and a.profile_action == "delete" and not a.map_artifacts:
        import map_artifacts
        import map_profiles

        # Legacy delete removes the artifacts (suppressed against
        # migration) and the legacy profile folder itself.
        map_artifacts.delete_artifacts(
            a.output,
            map_artifacts.legacy_profile_spec(
                a.map_profile, a.profile_part, "delete"
            ),
            emit=emit,
        )
        map_profiles.delete(a.output, a.map_profile, a.profile_part)
        emit(event="complete", stage="Map profiles deleted")
        return 0
    if not a.game:
        p.error("--game is required for import")
    if a.tool_config:
        config = json.loads(a.tool_config.read_text(encoding="utf-8-sig"))
        for key in [
            "assetstudio",
            "dotnet",
            "schema_probe",
            "rasterizers",
            "terrain_probe",
        ]:
            if getattr(a, key) is None and config.get(key):
                setattr(a, key, config[key] if key == "dotnet" else Path(config[key]))
    # Workers run in the private build folder, so caller-relative tool paths must
    # be resolved before any child process changes its working directory.
    for key in ("assetstudio", "schema_probe", "rasterizers", "terrain_probe"):
        value = getattr(a, key)
        if value is not None:
            setattr(a, key, value.expanduser().resolve())
    a.dotnet = a.dotnet or shutil.which("dotnet")
    if not a.assetstudio or not a.assetstudio.is_file():
        p.error("Choose AssetStudioModCLI.dll or provide a valid --tool-config")
    if not a.dotnet:
        p.error(".NET runtime not found; install it or provide --dotnet")
    importer = None
    try:
        importer = Importer(a)
        importer.start_monitor()
        if a.setup_artifacts:
            importer.execute_setup_artifacts(
                a.setup_artifacts, a.setup_sections
            )
        elif a.map_artifacts:
            import map_artifacts

            map_artifacts.execute(importer, a.map_artifacts)
        elif a.setup_maps is not None:
            # Legacy setup selection, translated to modular artifacts.
            import map_artifacts

            importer.execute_setup_artifacts(
                map_artifacts.legacy_setup_spec(
                    a.setup_maps,
                    a.setup_textures,
                    scanner=importer.profile.scanner_terrain,
                ),
                a.setup_sections,
            )
        elif a.map_profile:
            # Legacy profile selection, translated to modular artifacts.
            import map_artifacts

            map_artifacts.execute(
                importer,
                map_artifacts.legacy_profile_spec(
                    a.map_profile,
                    a.profile_part,
                    a.profile_action,
                    scanner=importer.profile.scanner_terrain,
                ),
            )
        elif a.section in ("terrain", "mesh3d", "terrain-colours"):
            # Legacy section names route to modular artifacts; the
            # core dataset no longer duplicates grids/mesh/textures.
            import map_artifacts

            map_artifacts.execute(
                importer,
                map_artifacts.default_spec(
                    a.terrain_source,
                    a.terrain_resolution,
                    getattr(a, "mesh_detail", None),
                    part=a.section,
                    scanner=importer.profile.scanner_terrain,
                ),
            )
        elif a.section in ("map", "all"):
            import map_artifacts

            importer.execute_setup_artifacts(
                map_artifacts.default_spec(
                    a.terrain_source,
                    a.terrain_resolution,
                    getattr(a, "mesh_detail", None),
                    part="all",
                    scanner=importer.profile.scanner_terrain,
                ),
                (
                    "encyclopedia,crafting,events,audio,planning,"
                    "fragment-models,field-guide,base-planner"
                    if a.section == "all"
                    else ""
                ),
            )
        elif a.section:
            importer.execute_addon(a.section)
        elif a.encyclopedia_only:
            importer.execute_encyclopedia()
        elif a.crafting_only:
            importer.execute_addon("crafting")
        elif a.events_only:
            importer.execute_addon("events")
        else:
            # Bare full import: fresh modular defaults beside the
            # other setup sections, never a duplicated core profile.
            import map_artifacts

            importer.execute_setup_artifacts(
                map_artifacts.default_spec(
                    a.terrain_source,
                    a.terrain_resolution,
                    getattr(a, "mesh_detail", None),
                    part="all",
                    scanner=importer.profile.scanner_terrain,
                ),
                "encyclopedia,crafting,events,audio,planning,"
                "fragment-models,field-guide,base-planner",
            )
        importer.emit_timing_summary(status="complete")
        importer.script_progress.complete()
        return 0
    except ImportCancelled as error:
        if importer is not None:
            importer.emit_timing_summary(status="cancelled")
        emit(event="cancelled", stage="Cancelled", message=str(error))
        return 2
    except Exception as error:
        if importer is not None:
            importer.emit_timing_summary(status="failed")
        # The message stays short for the UI; the traceback rides along
        # as detail so the log shows where it actually failed instead
        # of only str(error).
        import traceback

        emit(
            event="error",
            stage="Import failed",
            message=str(error),
            detail=traceback.format_exc(),
        )
        return 1
    finally:
        if importer is not None:
            importer.stop_monitor()
            importer.close()


if __name__ == "__main__":
    raise SystemExit(main())
