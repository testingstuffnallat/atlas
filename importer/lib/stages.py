"""Purpose-specific stage functions behind ``importer/scripts``.

Each function produces exactly one published section, one map
artifact, or one named intermediate. Shared evidence is prepared by
named intermediates and retained in the import build tree; a section
script copies only its own owned files into staging and the
orchestrator publishes them. Scripts run in-process on orchestrator
threads (see context.py) so intermediates are prepared once.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import struct
import subprocess
import uuid
from pathlib import Path

import fs_ops


def _imp(context):
    context.seed_build_data()
    return context.importer


def _data(context) -> Path:
    return _imp(context).build / "data"


def _copy(source: Path, destination: Path) -> None:
    """Copy atomically: readers see old or new, never mid-copy."""
    destination.parent.mkdir(parents=True, exist_ok=True)
    if not source.exists():
        raise ValueError(f"Import output is missing: {source}")
    temporary = destination.with_name(
        f".{destination.name}.tmp-{uuid.uuid4().hex}"
    )
    try:
        if source.is_dir():
            shutil.copytree(source, temporary)
        elif source.is_file():
            shutil.copy2(source, temporary)
        else:
            raise ValueError(f"Import output is missing: {source}")
        if destination.is_dir() and not destination.is_symlink():
            shutil.rmtree(destination)
        os.replace(temporary, destination)
    finally:
        if temporary.is_dir() and not temporary.is_symlink():
            shutil.rmtree(temporary, ignore_errors=True)
        elif temporary.exists() or temporary.is_symlink():
            temporary.unlink(missing_ok=True)


def _stage_files(context, node, names) -> Path:
    staging = context.staging(node["id"])
    data = _data(context)
    # Copy out under the build-data lock so pruning/publishing a
    # sibling section cannot delete or replace a file mid-stage.
    with context.locks["build-data"]:
        for name in names:
            _copy(data / name, staging / name)
    return staging


def _state(context, name: str) -> set:
    with context.state_lock:
        return context.__dict__.setdefault(name, set())


# Split-extractor sections share one combined document per job when
# at least two siblings are selected: the multi-purpose extractor
# runs once into an intermediate, each section slices its own part
# with --split-from. A single selected sibling keeps its --only run
# (and its own validation) exactly as before.
_COMBINED_GROUPS = {
    "planning": {"blueprint-rules", "scanner-rules", "temperature-rules", "fuel-power-rules"},
    "field-guide": {"food-rules", "garden-rules", "renewable-rules"},
    "details": {"encyclopedia-statistics", "encyclopedia-acquisition", "encyclopedia-game-reference"},
    "world-features": {"alien-arch-links", "brine-pools"},
    "base-planner": {"builder-catalogue", "placement-rules", "builder-models"},
}


def _use_combined(context, group: str) -> bool:
    selected = set(context.plan.get("_expanded_sections") or [])
    return len(selected & _COMBINED_GROUPS[group]) >= 2


def _combined_document(context, group: str, produce) -> Path:
    with context.locks["combined-document"]:
        cached = context.combined_documents.get(group)
        if cached is not None:
            return cached
        folder = context.scratch / "intermediates" / f"combined-{group}"
        folder.mkdir(parents=True, exist_ok=True)
        path = produce(folder)
        context.combined_documents[group] = path
        return path


def _language(importer) -> Path:
    return importer.game / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json"


def prepare_schema_evidence(context, node):
    importer = _imp(context)
    import import_game

    importer.schema(
        events=True,
        reference=True,
        types=import_game.PLANNING_TYPES + "," + import_game.FIELD_GUIDE_TYPES,
    )
    return context.intermediate_dir("schema-evidence")


def prepare_asset_exports(context, node):
    importer = _imp(context)
    importer.world_profile()
    importer.prepare_resources()
    return context.intermediate_dir("asset-exports")


def prepare_main_scene_dump(context, node):
    importer = _imp(context)
    import import_game

    folder = importer.build / "work/main-scene"
    importer.asset(
        importer.reference_main(), folder,
        "-m", "dump", "-t", "monoBehaviour",
        "--filter-by-name", import_game.MAIN_SCENE_DUMP_FILTER,
        "-g", "none", "-f", "assetName_pathID", "--export-asset-list", "xml",
    )
    importer.select_pda(folder)
    return folder


def prepare_techdata(context, node):
    importer = _imp(context)
    folder = importer.build / "work/field-guide-techdata"
    importer.asset(
        importer.game / "resources.assets", folder,
        "-t", "textAsset", "--filter-by-name", "EntityDistributions,TechData",
        "-g", "none",
    )
    return folder


def decode_world(context, node):
    importer = _imp(context)
    with context.locks["world-catalog"]:
        if "world-decode" not in _state(context, "_catalog_state"):
            importer._world_decode()
            _state(context, "_catalog_state").add("world-decode")
            seed = context.intermediate_dir("world-decode") / "seed"
            if seed.exists():
                shutil.rmtree(seed)
            seed.mkdir(parents=True)
            for name in ("metadata.json", "biomes.bin", "slots.bin", "cave-batches.json", "objects.bin"):
                source = importer.build / "data" / name
                if source.is_file():
                    shutil.copy2(source, seed / name)
            context.seed_dir = seed
    return context.seed_dir


def prepare_prefab_dumps(context, node):
    importer = _imp(context)
    with context.locks["world-catalog"]:
        if "prefab-dumps" not in _state(context, "_catalog_state"):
            importer.prepare_prefabs()
            _state(context, "_catalog_state").add("prefab-dumps")
    return importer.build / "work"


def prepare_terrain_stream(context, node):
    importer = _imp(context)
    source = node["source"]
    grid_ids = [e["id"] for e in node.get("artifacts", []) if e["kind"] == "grids"]
    mesh_ids = [e["id"] for e in node.get("artifacts", []) if e["kind"] == "mesh"]
    stage_root = context.scratch / f"terrain-stream-{source}-{uuid.uuid4().hex}"
    staged = importer.generate_source_group(
        source, grid_ids, mesh_ids, context.seed_dir, stage_root, small_caves=False
    )
    context.terrain_streams[source] = (stage_root, staged)
    return stage_root


def prepare_pda_entries(context, node):
    importer = _imp(context)
    folder = importer.build / "work/main-scene"
    if not (folder / "PDAData.txt").is_file():
        prepare_main_scene_dump(context, node)
    return folder


def prepare_pda_textures(context, node):
    importer = _imp(context)
    folder = importer.build / "work/encyclopedia-textures"
    importer.asset(
        importer.reference_main(), folder,
        "-t", "tex2d", "-f", "assetName_pathID", "-g", "none",
        "--export-asset-list", "xml",
    )
    if importer.profile.pointer_reference:
        importer.run(
            [importer.args.dotnet, importer.schema_probe_path(), "--asset-references",
             importer.args.assetstudio.parent / "AssetStudio.dll",
             folder / "source-links.json", importer.reference_main()],
            label="Resolving PDA image source files",
        )
    return folder


def extract_prefab_data(context, node):
    importer = _imp(context)
    with context.locks["details-context"]:
        if "prefab-data" not in _state(context, "_context_state"):
            importer._encyclopedia_prefabs()
            _state(context, "_context_state").add("prefab-data")
    return _data(context) / "encyclopedia-prefab-data.json"


def _ensure_overlay_evidence(context):
    with context.locks["world-catalog"]:
        _ensure_overlay_evidence_locked(context)


def _ensure_overlay_evidence_locked(context):
    importer = _imp(context)
    state = _state(context, "_catalog_state")
    if "overlay" in state:
        return
    importer.tool("prepare_placeholder_census.py", importer.game,
                  "--assetstudio", importer.args.assetstudio)
    importer.tool("extract_overlay_sites.py", importer.game)
    state.add("overlay")


def _assert_fragment_hosts_match_metadata(data: Path) -> None:
    """Fail loudly if a stage added types after tech-info ran.

    Fragment coverage completeness requires hosts_total to equal
    the final metadata type count; a mismatch means the ordering
    invariant above was broken and coverage can never complete,
    which must surface as an import failure with a named cause
    rather than a permanent Reimport Required badge.
    """
    metadata = json.loads((data / "metadata.json").read_text(encoding="utf-8-sig"))
    tech_info = json.loads((data / "tech-info.json").read_text(encoding="utf-8-sig"))
    hosts_total = tech_info.get("fragment_placements", {}).get("hosts_total")
    type_count = len(metadata.get("types", []))
    if hosts_total != type_count:
        raise ValueError(
            "Fragment host count "
            f"{hosts_total} does not match final metadata type count "
            f"{type_count}; a stage added metadata types after "
            "extract_tech_info ran"
        )


def _ensure_catalog_chain(context, *, catalog=False):
    importer = _imp(context)
    state = _state(context, "_catalog_state")
    with context.locks["world-catalog"]:
        _ensure_overlay_evidence(context)
        if "augment" not in state:
            importer.tool("augment_object_catalog.py", importer.game)
            importer.tool("augment_placeholder_objects.py", importer.game)
            state.add("augment")
        if "item-data" not in state:
            # Metadata must be final before extract_tech_info counts
            # fragment hosts: the ion placement pass appends the Ion
            # cube deposit type, and running it afterwards made
            # hosts_total permanently one short of the final type
            # count, so fragment coverage could never complete.
            # prepare_stats stays first: the deposit is already
            # scannable via work/ion-prefabs, and giving it
            # capability/drillable dumps would change dump
            # precedence and derived tech-info data. Placements
            # then finalise metadata, tech-info counts hosts, and
            # only the deposit by_entity patch runs afterwards --
            # it adds no types.
            importer.prepare_stats()
            if importer.profile.ion_cube_augmentation:
                importer.tool(
                    "augment_ion_cubes.py", importer.game, "--placements-only"
                )
            importer.tool("extract_tech_info.py")
            if importer.profile.ion_cube_augmentation:
                importer.tool(
                    "augment_ion_cubes.py", importer.game, "--tech-info-only"
                )
            importer.tool("extract_object_capabilities.py")
            importer.tool("build_entity_identifiers.py")
            state.add("item-data")
        if catalog and "catalog" not in state:
            importer.tool("build_catalog.py")
            state.add("catalog")
        # Unconditional, inside the lock: also covers the
        # cached-state path and any future late type-adder in
        # capabilities/identifiers/catalog.
        _assert_fragment_hosts_match_metadata(_data(context))


def prepare_planning_context(context, node):
    importer = _imp(context)
    import import_game

    with context.locks["planning-context"]:
        if "planning-context" in _state(context, "_context_state"):
            return importer.build / "work/planning"
        importer.schema(types=import_game.PLANNING_TYPES)
        folder = importer.build / "work/planning"
        for i, prefix in enumerate(("main.unity_", "essentials.unity_")):
            importer.asset(
                importer.reference_main() if i == 0 else importer.bundle(prefix),
                folder / str(i), "-m", "dump", "-t", "monoBehaviour",
                "--filter-by-name", import_game.MAIN_SCENE_DUMP_FILTER,
                "-g", "none", "-f", "assetName_pathID", "--export-asset-list", "xml",
            )
            if i == 0:
                importer.select_pda(folder / "0")
        importer.asset(
            importer.bundle("maproomfunctionality.prefab_"), folder / "2",
            "-m", "dump", "-t", "monoBehaviour", "--filter-by-name", "MapRoomFunctionality",
            "-g", "none", "-f", "assetName_pathID",
        )
        if not (_data(context) / "overlay-sites.json").is_file():
            decode_world(context, node)
            prepare_prefab_dumps(context, node)
            with context.locks["world-catalog"]:
                _ensure_overlay_evidence(context)
        _state(context, "_context_state").add("planning-context")
    return folder


def _planning_tool(context, only, output):
    importer = _imp(context)
    prepare_planning_context(context, {"id": "intermediate:planning-context"})
    if only in (None, "scanner-rules"):
        prepare_prefab_dumps(context, {"id": "intermediate:planning-context"})
    if only in (None, "blueprint-rules"):
        # Blueprint routes join Data Box sites and event unlocks;
        # regenerate that evidence for this generation instead of
        # joining whatever generation seeded build/data.
        with context.locks["world-catalog"]:
            _ensure_overlay_evidence(context)
        _ensure_events_evidence(context)
    importer.tool(
        "extract_planning.py",
        "--evidence", importer.build / "evidence",
        "--dump", importer.build / "work/planning",
        "--language", _language(importer),
        "--output", output,
        "--context", _data(context),
        "--tech-data", importer.build / "work/field-guide-techdata/TechData.txt",
        "--work", importer.build / "work",
        *(["--only", only] if only else []),
    )


def _ensure_blueprint_evidence(context):
    with context.locks["blueprint-evidence"]:
        if "blueprint-evidence" in _state(context, "_context_state"):
            return
        if _use_combined(context, "planning"):
            combined = _combined_document(
                context, "planning",
                lambda folder: (_planning_tool(context, None, folder / "combined.json"), folder / "combined.json")[1],
            )
            _imp(context).tool(
                "extract_planning.py", "--split-from", combined,
                "--only", "blueprint-rules",
                "--output", _data(context) / "blueprint-rules.json",
            )
        else:
            _planning_tool(context, "blueprint-rules", _data(context) / "blueprint-rules.json")
        _state(context, "_context_state").add("blueprint-evidence")


def _ensure_recipes_evidence(context):
    with context.locks["recipes-evidence"]:
        if "recipes-evidence" in _state(context, "_context_state"):
            return
        _imp(context).recipes(icons=False)
        _state(context, "_context_state").add("recipes-evidence")


def _ensure_events_evidence(context):
    with context.locks["events-evidence"]:
        if "events-evidence" in _state(context, "_context_state"):
            return
        _imp(context).events(audio=False)
        _state(context, "_context_state").add("events-evidence")


def _ensure_encyclopedia_evidence(context):
    with context.locks["encyclopedia-evidence"]:
        if "encyclopedia-evidence" in _state(context, "_context_state"):
            return
        importer = _imp(context)
        prepare_pda_entries(context, {"id": "intermediate:pda-entries"})
        importer.tool(
            "extract_encyclopedia.py",
            "--dump", importer.build / "work/main-scene/PDAData.txt",
            "--textures", importer.build / "work/encyclopedia-textures",
            "--language", _language(importer), "--output", _data(context),
            "--only", "entries",
        )
        _state(context, "_context_state").add("encyclopedia-evidence")

def prepare_details_context(context, node):
    with context.locks["details-context"]:
        if "details-context" in _state(context, "_context_state"):
            return _data(context)
        extract_prefab_data(context, node)
        _ensure_encyclopedia_evidence(context)
        _ensure_recipes_evidence(context)
        _ensure_events_evidence(context)
        _ensure_catalog_chain(context)
        _state(context, "_context_state").add("details-context")
    return _data(context)


def prepare_world_feature_census(context, node):
    _ensure_catalog_chain(context, catalog=True)
    return _data(context)


def prepare_builder_census(context, node):
    importer = _imp(context)
    with context.locks["builder-census"]:
        if "builder-census" in _state(context, "_context_state"):
            return importer.build / "work/base-planner"
        extract_prefab_data(context, node)
        if importer.profile.events_before_planning:
            _ensure_events_evidence(context)
        data = _data(context)
        if not (data / "manifest.json").is_file():
            (data / "manifest.json").write_text(
                json.dumps({"format_version": 2, "game_id": context.game_id}) + "\n",
                encoding="utf-8",
            )
        _state(context, "_context_state").add("builder-census")
    return importer.build / "work/base-planner"


def prepare_model_cache(context, node):
    # Retained shared cache beside asset-export-cache; per-entry
    # locks live in locks/ and are taken by the cache itself.
    root = _imp(context).model_cache_path()
    with context.locks["model-cache"]:
        for name in ("bundles", "textures", "locks"):
            (root / name).mkdir(parents=True, exist_ok=True)
    return root


# ---------------------------------------------------------------- map sections

def _placement_ids(context):
    data = _data(context)
    metadata = json.loads((data / "metadata.json").read_text(encoding="utf-8-sig"))
    types = metadata.get("types", [])
    sources = metadata.get("sources", [])
    raw = (data / "objects.bin").read_bytes()
    if len(raw) % 20:
        raise ValueError("Truncated placement records")
    seen = {}
    objects = []
    for offset in range(0, len(raw), 20):
        x, y, z, entity, source = struct.unpack_from("<fffII", raw, offset)
        prefab = types[entity].get("prefab", "") if entity < len(types) else ""
        batch = sources[source] if source < len(sources) else str(source)
        key = (prefab, round(x, 3), round(y, 3), round(z, 3), batch)
        ordinal = seen.get(key, 0)
        seen[key] = ordinal + 1
        digest = hashlib.sha256(
            f"{prefab}\0{key[1]:.3f}\0{key[2]:.3f}\0{key[3]:.3f}\0{batch}\0{ordinal}".encode()
        ).hexdigest()[:24]
        objects.append(f"obj:{digest}")
    slots_raw = (data / "slots.bin").read_bytes() if (data / "slots.bin").is_file() else b""
    slots = []
    seen = {}
    for offset in range(0, len(slots_raw) - 27, 28):
        x, y, z, biome, mask, density, source = struct.unpack_from("<fffIIfI", slots_raw, offset)
        batch = sources[source] if source < len(sources) else str(source)
        key = (biome, mask, round(x, 3), round(y, 3), round(z, 3), batch)
        ordinal = seen.get(key, 0)
        seen[key] = ordinal + 1
        digest = hashlib.sha256(
            f"slot\0{biome}\0{mask}\0{key[2]:.3f}\0{key[3]:.3f}\0{key[4]:.3f}\0{batch}\0{ordinal}".encode()
        ).hexdigest()[:24]
        slots.append(f"slot:{digest}")
    document = {"schema_version": 1, "objects": objects, "slots": slots}
    (data / "placement-ids.json").write_text(
        json.dumps(document, indent=2) + "\n", encoding="utf-8"
    )


def assemble_map_objects(context, node):
    _ensure_catalog_chain(context, catalog=True)
    _placement_ids(context)
    return _stage_files(context, node, [
        "metadata.json", "objects.bin", "slots.bin", "biomes.bin",
        "cave-batches.json", "catalog.json", "placement-ids.json",
    ])


def _container_size_stems(game_id):
    """(bundle prefix, host TechType) for non-EntTech container hosts.

    The alien-containment planter, scanner-room functionality and
    filtration module live in their own prefab bundles in both
    games; the Cyclops built-in lockers and lifepod locker live in
    the Subnautica Cyclops/escapepod scenes, which Below Zero does
    not have. The save reader records these host TechTypes, so
    their serialized StorageContainer sizes join tech-info under
    exactly these names.
    """
    stems = [
        ("waterpark.prefab_", "BaseWaterPark"),
        ("waterparklarge.prefab_", "BaseWaterPark"),
        ("maproomfunctionality.prefab_", "BaseMapRoom"),
        ("filtrationmachine.prefab_", "BaseFiltrationMachine"),
    ]
    if game_id == "subnautica":
        stems += [
            ("cyclops.unity_", "CyclopsLocker"),
            ("escapepod.unity_", "EscapePod"),
        ]
    return stems


def extract_item_data(context, node):
    importer = _imp(context)
    _ensure_catalog_chain(context)
    extract_prefab_data(context, node)
    staging = _stage_files(context, node, [
        "tech-info.json", "object-capabilities.json", "entity-identifiers.json",
    ])
    # Warper properties belong to this section's tech-info output;
    # derive the final file in staging from immutable evidence.
    importer.tool(
        "warper_info.py",
        "--tech-info", _data(context) / "tech-info.json",
        "--prefab-data", _data(context) / "encyclopedia-prefab-data.json",
        "--metadata", _data(context) / "metadata.json",
        "--code", importer.build / "evidence",
        "--output", staging / "tech-info.json",
    )
    # Serialized container sizes and prefab identities also belong
    # to this section; the tool fails the section when prefab data
    # proves no container sizes, rather than publishing grids
    # Inspect cannot draw. Non-EntTech hosts are dumped by bundle
    # stem: bundle() fails loudly when a stem is missing or
    # ambiguous, and the tool fails when a dump proves no size.
    stem_dumps = []
    for prefix, tech in _container_size_stems(context.game_id):
        stem = prefix.rstrip("_")
        folder = importer.build / "work/container-sizes" / stem
        importer.asset(
            importer.bundle(prefix), folder,
            "-m", "dump", "-t", "monoBehaviour",
            "--filter-by-name", "StorageContainer",
            "-g", "none", "-f", "assetName_pathID",
            expect_nonempty=True,
        )
        stem_dumps += ["--stem-dump", f"{stem}={tech}={folder}"]
    importer.tool(
        "container_sizes.py",
        "--tech-info", staging / "tech-info.json",
        "--prefab-data", _data(context) / "encyclopedia-prefab-data.json",
        "--identifiers", staging / "entity-identifiers.json",
        *stem_dumps,
    )
    return staging


def extract_sites(context, node):
    with context.locks["world-catalog"]:
        _ensure_overlay_evidence(context)
    return _stage_files(context, node, ["overlay-sites.json"])


def extract_lifepod_mask(context, node):
    _imp(context).spawn_area()
    return _stage_files(context, node, ["lifepod-start-mask.bin"])


def _aurora_dump(context, *, meshes=False):
    importer = _imp(context)
    with context.locks["world-catalog"]:
        if "aurora-dump" not in _state(context, "_catalog_state"):
            aurora = importer.bundle("aurora.unity_")
            importer.asset(
                aurora, importer.build / "work/aurora-dump",
                "-m", "dump", "--load-all",
                "-t", "gameObject,monoBehaviour,transform,meshFilter",
                "--export-asset-list", "xml", "-g", "none",
            )
            _state(context, "_catalog_state").add("aurora-dump")
        if meshes and "aurora-meshes" not in _state(context, "_catalog_state"):
            importer.asset(
                importer.bundle("aurora.unity_"),
                importer.build / "work/aurora-all-meshes",
                "-t", "mesh", "--filter-by-name", "^starship_(crashed|exploded_)|^hull$",
                "--filter-with-regex", "-f", "assetName_pathID", "-g", "none",
            )
            _state(context, "_catalog_state").add("aurora-meshes")


def extract_aurora_shape(context, node):
    importer = _imp(context)
    _aurora_dump(context, meshes=True)
    importer.tool(
        "extract_aurora_shape.py",
        "--dump", "work/aurora-dump", "--meshes", "work/aurora-all-meshes",
        "--extra-meshes", "work/aurora-all-meshes",
        "--bundle", importer.bundle("aurora.unity_"),
    )
    return _stage_files(context, node, ["aurora-shape.json"])


def extract_aurora_hazards(context, node):
    importer = _imp(context)
    _aurora_dump(context)
    importer.tool("extract_aurora_hazards.py", "--dump", "work/aurora-dump",
                  "--game", importer.game)
    return _stage_files(context, node, ["aurora-hazards.json"])


def extract_sea_treader_paths(context, node):
    importer = _imp(context)
    importer.asset(
        importer.bundle("seatreader.prefab_"), importer.build / "work/routes-source",
        "-m", "dump", "-t", "monoBehaviour", "--export-asset-list", "xml",
    )
    importer.tool("extract_routes_placement.py", "--game", importer.game,
                  "--only", "sea-treader")
    return _stage_files(context, node, ["sea-treader-paths.json"])


def extract_vehicle_bay(context, node):
    importer = _imp(context)
    constructor = importer.bundle("constructor.prefab_")
    importer.asset(constructor, importer.build / "work/mvb-source",
                   "-t", "monoBehaviour", "--export-asset-list", "xml", "-g", "none")
    importer.asset(constructor, importer.build / "work/mvb-mask",
                   "-t", "tex2d", "--filter-by-name", "ValidConstructorPlacementMask",
                   "--export-asset-list", "xml", "-g", "none")
    importer.asset(constructor, importer.build / "work/mvb-dump",
                   "-m", "dump", "--load-all", "--export-asset-list", "xml", "-g", "none")
    importer.tool("extract_routes_placement.py", "--game", importer.game,
                  "--only", "vehicle-bay")
    return _stage_files(context, node, ["mvb-placement.json", "mvb-placement-mask.bin"])


def extract_save_floorplans(context, node):
    importer = _imp(context)
    importer.schema(types="PingType,CyclopsRooms")
    staging = context.staging(node["id"])
    importer.tool(
        "extract_save_floorplans.py",
        "--game", importer.game,
        "--output", staging / "save-floorplans.json",
        "--work", importer.build / "work/save-floorplans",
        "--assetstudio", importer.args.assetstudio,
        "--dotnet", importer.args.dotnet,
        "--schema-probe", importer.schema_probe_path(),
        "--model-cache", importer.model_cache_path(),
        "--enttech", importer.build / "evidence/EntTechData.txt",
        "--evidence", importer.build / "evidence",
        "--language", _language(importer),
    )
    return staging


def extract_pda_signal_icons(context, node):
    importer = _imp(context)
    config = importer.build / "work/media-tools.json"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(
        json.dumps(
            dict(dotnet=str(importer.args.dotnet),
                 assetstudio=str(importer.args.assetstudio))
        ),
        encoding="utf-8",
    )
    staging = context.staging(node["id"])
    importer.tool(
        "extract_crafting_icons.py",
        "--mode", "pings",
        "--game", importer.game,
        "--tool-config", config,
        "--output", staging,
        "--work", importer.build / "work/ping-icons",
    )
    return staging


# ---------------------------------------------------------------- artifacts

def extract_palette(context, node):
    importer = _imp(context)
    import map_artifacts

    with context.locks["terrain-colours"]:
        colours = importer.terrain_colour_materials()
        staging = context.staging(node["id"])
        map_artifacts._split_colours(colours, palette_stage=staging)
    return staging


def _terrain_staged(context, kind, identity):
    source = "mini2" if identity.startswith("mini2") else "full"
    _root, staged = context.terrain_streams[source]
    return staged[(kind, identity)]


def build_small_caves(context, node):
    importer = _imp(context)
    identity = node["artifact"]["id"]
    source = "mini2" if identity.startswith("mini2") else "full"
    root, staged = context.terrain_streams[source]
    importer.name_small_caves(staged[("grids", identity)], root, identity)
    return staged[("grids", identity)]


def build_grid(context, node):
    import map_artifacts

    identity = node["artifact"]["id"]
    folder = _terrain_staged(context, "grids", identity)
    if not map_artifacts.grids_ready(folder, identity):
        raise ValueError(f"Terrain Grid {identity} did not generate completely")
    staging = context.staging(node["id"])
    for name in map_artifacts.GRID_FILES:
        _copy(folder / name, staging / name)
    return staging


def build_mesh(context, node):
    import import_game
    import map_artifacts

    identity = node["artifact"]["id"]
    folder = _terrain_staged(context, "mesh", identity)
    import_game.validate_view_mesh(folder / "mesh3d")
    if not map_artifacts.mesh_ready(folder):
        raise ValueError(f"Terrain Mesh {identity} did not generate completely")
    staging = context.staging(node["id"])
    _copy(folder / "mesh3d", staging / "mesh3d")
    return staging


def _verify_artifact_generation(context, folder, label):
    """Fail loud when an input artifact is another generation."""
    try:
        doc = json.loads((Path(folder) / "artifact.json").read_text(encoding="utf-8-sig"))
    except (OSError, ValueError):
        raise ValueError(f"{label} has no valid manifest; reimport it first")
    if doc.get("game_id") != context.game_id:
        raise ValueError(f"{label} is for another game; reimport it first")
    if context.source_fingerprint and doc.get("source_fingerprint") != context.source_fingerprint:
        raise ValueError(f"{label} is from a previous game version; reimport it first")


def sample_mapping(context, node):
    importer = _imp(context)
    identity = node["artifact"]["id"]
    if identity.startswith("mini2"):
        raise ValueError("Scanner Terrain Texture Mapping is disabled")
    mesh_folder = context.output / "map-artifacts/meshes" / identity
    palette_folder = context.output / "map-artifacts/palette"
    _verify_artifact_generation(context, mesh_folder, f"Terrain Mesh {identity}")
    _verify_artifact_generation(context, palette_folder, "Texture Palette")
    stage_root = context.scratch / f"mapping-{identity}-{uuid.uuid4().hex}"
    with context.locks["terrain-colours"]:
        staged = importer.sample_mapping(
            identity, mesh_folder, palette_folder, context.seed_dir, stage_root
        )
        staging = context.staging(node["id"])
        for path in sorted(staged.iterdir()):
            _copy(path, staging / path.name)
    return staging


def build_mesh_depth(context, node):
    """Mesh Depth sidecar for one mesh/grid pair via the Atlas binary."""
    entry = node["artifact"]
    import map_artifacts

    # A missing grid is a clear plan error, never a "none" folder.
    map_artifacts.validate_artifact_entry(entry, context.game_id)
    mesh_id, grid_id = entry["id"], entry["grid_id"]
    tools = context.plan.get("tools") or {}
    executable = tools.get("atlas_executable") or context.plan.get("atlas_executable")
    if not executable:
        raise ValueError("Mesh Depth requires the Atlas executable in the import plan")
    options = context.plan.get("mesh_depth") or {}
    resolution = int(options.get("resolution") or 8192)
    memory = int(options.get("memory_mb") or 1024)
    root = context.output / "map-artifacts"
    view = context.scratch / f"mesh-depth-view-{mesh_id}-{grid_id}-{uuid.uuid4().hex}"
    view.mkdir(parents=True)
    grid = root / "grids" / grid_id
    mesh = root / "meshes" / mesh_id
    if not grid.is_dir():
        raise ValueError(
            f"Mesh Depth {mesh_id} requires Terrain Grid {grid_id}, "
            "which is not imported"
        )
    if not (mesh / "mesh3d").is_dir():
        raise ValueError(
            f"Mesh Depth requires Terrain Mesh {mesh_id}, which is not imported"
        )
    _ = context.importer  # source fingerprint for generation check
    _verify_artifact_generation(context, mesh, f"Terrain Mesh {mesh_id}")
    _verify_artifact_generation(context, grid, f"Terrain Grid {grid_id}")
    for path in sorted(grid.iterdir()):
        if path.is_file() and path.name != "artifact.json":
            try:
                os.link(path, view / path.name)
            except OSError:
                shutil.copy2(path, view / path.name)
    _copy(mesh / "mesh3d", view / "mesh3d")
    output = context.scratch / f"mesh-depth-out-{uuid.uuid4().hex}"
    output.mkdir(parents=True)
    command = [
        str(executable), "--mesh-depth-prototype", str(view), str(output),
        "--resolution", str(resolution), "--memory-mb", str(memory), "--no-compare",
    ]
    result = fs_ops.run_child(command, env=dict(os.environ), capture_output=True, text=True, encoding="utf-8", errors="replace", retry_transient=True, timeout=7200, logger=lambda m: print(m, flush=True))
    if result.returncode:
        raise RuntimeError(
            "Mesh Depth generation failed: " + (result.stderr or result.stdout)[-4000:]
        )
    cache = output / "mesh-depth-cache"
    # Staging validates the sidecar manifest and its strips
    # before the orchestrator describes or publishes anything.
    map_artifacts.validate_mesh_depth_manifest(cache)
    staging = context.staging(node["id"])
    for path in sorted(cache.iterdir()):
        if path.name == "bin":
            continue
        _copy(path, staging / path.name)
    map_artifacts.validate_mesh_depth_manifest(staging)
    return staging

def _prune_unreferenced(context, folder_name: str, index_name: str) -> None:
    with context.locks["build-data"]:
        """Remove seeded files the new index no longer references.

        Icon/audio extraction writes into build/data seeded from the
        published flat view. Without pruning, hash-named files from a
        previous game version would be staged and published forever
        even though the replacement index does not reference them.
        """
        data = _data(context)
        index = json.loads((data / index_name).read_text(encoding="utf-8-sig"))
        prefix = folder_name + "/"
        referenced: set[str] = set()

        def collect(value) -> None:
            if isinstance(value, str):
                if value.startswith(prefix):
                    referenced.add(value[len(prefix):])
            elif isinstance(value, dict):
                for child in value.values():
                    collect(child)
            elif isinstance(value, list):
                for child in value:
                    collect(child)

        collect(index)
        folder = data / folder_name
        if not folder.is_dir():
            raise ValueError(f"Import output is missing: {folder}")
        missing = sorted(name for name in referenced if not (folder / name).is_file())
        if missing:
            raise ValueError(f"{index_name} references missing files: {missing}")
        for path in sorted(folder.rglob("*"), reverse=True):
            if path.is_file() or path.is_symlink():
                if path.relative_to(folder).as_posix() not in referenced:
                    path.unlink()
            elif path.is_dir():
                try:
                    path.rmdir()
                except OSError:
                    pass

# ---------------------------------------------------------------- crafting/events

def extract_recipes(context, node):
    _imp(context).recipes(icons=False)
    _state(context, "_context_state").add("recipes-evidence")
    return _stage_files(context, node, ["recipes.json"])


def extract_icons(context, node):
    importer = _imp(context)
    _ensure_recipes_evidence(context)
    importer.icons()
    _prune_unreferenced(context, "crafting-icons", "crafting-icons.json")
    return _stage_files(context, node, ["crafting-icons", "crafting-icons.json"])


def extract_events(context, node):
    _imp(context).events(audio=False)
    _state(context, "_context_state").add("events-evidence")
    return _stage_files(context, node, ["events.json"])


def extract_event_audio(context, node):
    importer = _imp(context)
    _ensure_events_evidence(context)
    importer.event_audio()
    _prune_unreferenced(context, "event-audio", "event-audio.json")
    return _stage_files(context, node, ["event-audio", "event-audio.json"])


# ---------------------------------------------------------------- tools

def _planning_section(context, node, only, filename):
    staging = context.staging(node["id"])
    if _use_combined(context, "planning"):
        combined = _combined_document(
            context, "planning",
            lambda folder: (_planning_tool(context, None, folder / "combined.json"), folder / "combined.json")[1],
        )
        _imp(context).tool(
            "extract_planning.py", "--split-from", combined,
            "--only", only, "--output", staging / filename,
        )
    else:
        _planning_tool(context, only, staging / filename)
    _copy(staging / filename, _data(context) / filename)
    if only == "blueprint-rules":
        _state(context, "_context_state").add("blueprint-evidence")
    return staging


def extract_blueprint_rules(context, node):
    return _planning_section(context, node, "blueprint-rules", "blueprint-rules.json")


def extract_scanner_rules(context, node):
    return _planning_section(context, node, "scanner-rules", "scanner-rules.json")


def extract_temperature_rules(context, node):
    return _planning_section(context, node, "temperature-rules", "temperature-rules.json")


def extract_fuel_power_rules(context, node):
    return _planning_section(context, node, "fuel-power-rules", "fuel-power-rules.json")


def extract_commands(context, node):
    importer = _imp(context)
    prepare_planning_context(context, {"id": "intermediate:planning-context"})
    helper = importer.schema_probe_path()
    if not helper.is_file():
        raise RuntimeError("SchemaProbe.dll is missing")
    # Handler evidence first: which essentials components to dump
    # beyond the location tables is proved by the handlers
    # themselves (a component whose serialized prefab array a
    # handler matches names against), never hardcoded here.
    evidence = importer.build / "evidence/console-commands.json"
    importer.run(
        [importer.args.dotnet, helper, "--console-commands",
         importer.game / "Managed/Assembly-CSharp.dll", evidence],
        label="Reading console commands",
    )
    import re

    prefab_types = set()
    recorded = json.loads(evidence.read_text(encoding="utf-8-sig"))
    for handler in recorded.get("handlers") or []:
        sources = [
            entry.get("source") or ""
            for entry in handler.get("sources") or []
        ] or [handler.get("source") or ""]
        for source in sources:
            for local, _field in re.findall(
                r"\bGameObject\s+(\w+)\s*=\s*(\w+)\s*\[\s*\w+\s*\]", source
            ):
                if re.search(
                    r"string\.Equals\(\s*(?:"
                    + r"(?:\(\([\w.]+\)\s*|\([\w.]+\)\s*)?"
                    + re.escape(local)
                    + r"\)?\.name\s*,\s*\w+|\w+\s*,\s*"
                    + r"(?:\(\([\w.]+\)\s*|\([\w.]+\)\s*)?"
                    + re.escape(local)
                    + r"\)?\.name)\b",
                    source,
                ):
                    type_name = str(handler.get("type", ""))
                    prefab_types.add(
                        type_name.rsplit(".", 1)[-1].rsplit("+", 1)[-1]
                    )
    # The location tables are ScriptableObject assets named
    # *CommandData (BiomeCommandData, GotoCommandData) in the
    # essentials Addressables bundle, not resources.assets.
    # Filtering by the TeleportCommandData class name matched
    # nothing: --filter-by-text searches container text, and the
    # class name is not in the serialized bytes. The extractor
    # validates each dump's exact layout, so the loose name
    # filter cannot admit a non-location table, and a locations
    # handler with no matching table fails loudly there. Prefab
    # array components ride the same dump, with the asset list
    # naming each component's serialized file for pointer
    # resolution.
    teleport = importer.build / "work/commands-teleport"
    importer.asset(
        importer.bundle("essentials.unity_"), teleport,
        "-m", "dump", "-t", "monoBehaviour",
        "--filter-by-name",
        ",".join(["CommandData", *sorted(prefab_types)]),
        "-g", "none",
        "-f", "assetName_pathID", "--export-asset-list", "xml",
        expect_nonempty=True,
    )
    references = importer.build / "work/commands-asset-references.json"
    importer.run(
        [importer.args.dotnet, helper, "--asset-references",
         importer.args.assetstudio.parent / "AssetStudio.dll",
         references, importer.bundle("essentials.unity_")],
        label="Resolving command prefab references",
    )
    # TechData alone, exported by this stage so Commands stays
    # independently importable: recipe TechTypes are the values a
    # TechData.GetIngredients handler accepts.
    techdata = importer.build / "work/commands-techdata"
    importer.asset(
        importer.game / "resources.assets", techdata,
        "-t", "textAsset", "--filter-by-name", "TechData",
        "-g", "none",
    )
    staging = context.staging(node["id"])
    importer.tool(
        "extract_commands.py", "--evidence", evidence,
        "--output", staging / "commands.json",
        "--teleport-data", teleport,
        # Key-domain tables (PDAData, goal tables, on-goal unlocks)
        # ride the planning-context dumps this stage already
        # prepares, so Commands stays independently importable.
        "--key-data", importer.build / "work/planning/0",
        "--key-data", importer.build / "work/planning/1",
        "--language-dir", _language(importer).parent,
        "--tours-dir",
        importer.game / "StreamingAssets/SNUnmanagedData/phototours",
        "--addressables-catalog",
        next((importer.game / "StreamingAssets/aa" / name
              for name in ("catalog.json", "catalog.bin")
              if (importer.game / "StreamingAssets/aa" / name).is_file()),
             importer.game / "StreamingAssets/aa/catalog.json"),
        "--techdata", techdata / "TechData.txt",
        "--prefabs-db",
        importer.game / "StreamingAssets/SNUnmanagedData/prefabs.db",
        "--essentials-dump", teleport,
        "--asset-references", references,
        "--bundle-dir", importer.bundles,
        "--schemaprobe", helper,
        "--assetstudio-dll",
        importer.args.assetstudio.parent / "AssetStudio.dll",
        "--dotnet", importer.args.dotnet,
    )
    return staging


def _field_guide_section(context, node, only, filename):
    importer = _imp(context)
    import import_game

    importer.schema(types=import_game.FIELD_GUIDE_TYPES)
    extract_prefab_data(context, node)
    _ensure_blueprint_evidence(context)
    staging = context.staging(node["id"])
    if _use_combined(context, "field-guide"):
        def produce(folder):
            importer.tool(
                "extract_field_guide.py",
                "--context", _data(context), "--code", importer.build / "evidence",
                "--tech-data", importer.build / "work/field-guide-techdata/TechData.txt",
                "--output", folder / "combined.json",
            )
            return folder / "combined.json"
        combined = _combined_document(context, "field-guide", produce)
        importer.tool(
            "extract_field_guide.py", "--split-from", combined,
            "--only", only, "--output", staging / filename,
        )
    else:
        importer.tool(
            "extract_field_guide.py",
            "--context", _data(context), "--code", importer.build / "evidence",
            "--tech-data", importer.build / "work/field-guide-techdata/TechData.txt",
            "--output", staging / filename, "--only", only,
        )
    return staging


def extract_food_rules(context, node):
    return _field_guide_section(context, node, "food-rules", "food-rules.json")


def extract_garden_rules(context, node):
    return _field_guide_section(context, node, "garden-rules", "garden-rules.json")


def extract_renewable_rules(context, node):
    return _field_guide_section(context, node, "renewable-rules", "renewable-rules.json")


# ---------------------------------------------------------------- encyclopedia

def extract_encyclopedia_entries(context, node):
    importer = _imp(context)
    prepare_pda_entries(context, node)
    staging = context.staging(node["id"])
    importer.tool(
        "extract_encyclopedia.py",
        "--dump", importer.build / "work/main-scene/PDAData.txt",
        "--textures", importer.build / "work/encyclopedia-textures",
        "--language", _language(importer), "--output", staging,
        "--only", "entries",
    )
    _copy(staging / "encyclopedia.json", _data(context) / "encyclopedia.json")
    _state(context, "_context_state").add("encyclopedia-evidence")
    return staging


def extract_encyclopedia_images(context, node):
    importer = _imp(context)
    staging = context.staging(node["id"])
    importer.tool(
        "extract_encyclopedia.py",
        "--dump", importer.build / "work/main-scene/PDAData.txt",
        "--textures", importer.build / "work/encyclopedia-textures",
        "--language", _language(importer), "--output", staging,
        "--only", "images",
    )
    return staging


def _details_section(context, node, only, filename, extra=()):
    importer = _imp(context)
    prepare_details_context(context, node)
    staging = context.staging(node["id"])
    data = _data(context)
    arguments = [
        "extract_encyclopedia_details.py",
        "--encyclopedia", data / "encyclopedia.json",
        "--pda", importer.build / "work/main-scene/PDAData.txt",
        "--enum", importer.build / "evidence/TechType.cs",
        "--tech-data", importer.build / "work/field-guide-techdata/TechData.txt",
        "--prefab-data", data / "encyclopedia-prefab-data.json",
        "--code", importer.build / "evidence",
        "--metadata", data / "metadata.json",
        "--tech-info", data / "tech-info.json",
        "--recipes", data / "recipes.json",
        "--events", data / "events.json",
        "--overlay-sites", data / "overlay-sites.json",
    ]
    if _use_combined(context, "details"):
        def produce(folder):
            importer.tool(*arguments, "--output", folder / "combined.json")
            return folder / "combined.json"
        combined = _combined_document(context, "details", produce)
        importer.tool(
            "extract_encyclopedia_details.py", "--split-from", combined,
            "--only", only, "--output", staging / filename,
        )
    else:
        importer.tool(*arguments, "--output", staging / filename, "--only", only)
    for name in extra:
        _copy(data / name, staging / name)
    return staging


def extract_statistics(context, node):
    return _details_section(
        context, node, "statistics", "encyclopedia-statistics.json",
        extra=("encyclopedia-prefab-data.json",),
    )


def extract_acquisition(context, node):
    return _details_section(context, node, "acquisition", "encyclopedia-acquisition.json")


def extract_game_reference(context, node):
    return _details_section(
        context, node, "game-reference", "encyclopedia-game-reference.json"
    )


# ---------------------------------------------------------------- base planning

def _base_planner_tool(context, node, only, staging):
    importer = _imp(context)
    prepare_builder_census(context, node)
    data = _data(context)
    arguments = [
        "extract_base_planner.py",
        "--game", importer.game, "--data", data, "--output", staging,
        "--work", importer.build / "work/base-planner",
        "--assetstudio", importer.args.assetstudio,
        "--dotnet", importer.args.dotnet,
        "--schema-probe", importer.schema_probe_path(),
        "--model-cache", importer.model_cache_path(),
        *(["--only", only] if only else []),
    ]
    if importer.profile.events_before_planning and (data / "events.json").is_file():
        arguments += ["--events", data / "events.json"]
    with context.locks["builder-census"]:
        importer.tool(*arguments)


def _base_planner_section(context, node, only):
    staging = context.staging(node["id"])
    if not _use_combined(context, "base-planner"):
        _base_planner_tool(context, node, only, staging)
        return staging
    def produce(folder):
        _base_planner_tool(context, node, None, folder)
        return folder
    combined = _combined_document(context, "base-planner", produce)
    if only == "builder-models":
        _copy(combined / "base-planner-models", staging / "base-planner-models")
    else:
        _imp(context).tool(
            "extract_base_planner.py",
            "--split-from", combined / "base-planner.json",
            "--only", only, "--output", staging,
        )
    return staging


def extract_builder_catalogue(context, node):
    return _base_planner_section(context, node, "builder-catalogue")


def extract_placement_rules(context, node):
    return _base_planner_section(context, node, "placement-rules")


def extract_builder_models(context, node):
    return _base_planner_section(context, node, "builder-models")


# ---------------------------------------------------------------- unfinished

def _world_feature_section(context, node, only, filename):
    importer = _imp(context)
    prepare_world_feature_census(context, node)
    staging = context.staging(node["id"])
    if _use_combined(context, "world-features"):
        def produce(folder):
            importer.tool(
                "extract_world_features.py",
                "--game", importer.game, "--data", _data(context),
                "--work", importer.build / "work/world-features",
                "--output", folder / "combined.json",
                "--assetstudio", importer.args.assetstudio,
                "--dotnet", importer.args.dotnet,
            )
            return folder / "combined.json"
        combined = _combined_document(context, "world-features", produce)
        importer.tool(
            "extract_world_features.py", "--split-from", combined,
            "--only", only, "--output", staging / filename,
        )
    else:
        importer.tool(
            "extract_world_features.py",
            "--game", importer.game, "--data", _data(context),
            "--work", importer.build / "work/world-features",
            "--output", staging / filename,
            "--assetstudio", importer.args.assetstudio,
            "--dotnet", importer.args.dotnet, "--only", only,
        )
    return staging


def extract_alien_arch_links(context, node):
    return _world_feature_section(context, node, "alien-arch-links", "alien-arch-links.json")


def extract_brine_pools(context, node):
    return _world_feature_section(context, node, "brine-pools", "brine-pools.json")


def extract_aurora_models(context, node):
    _imp(context).aurora_models()
    return _stage_files(context, node, ["aurora-models"])


def extract_base_models(context, node):
    _ensure_catalog_chain(context, catalog=True)
    _imp(context).base_models()
    return _stage_files(context, node, ["base-models"])


def extract_object_models(context, node):
    _ensure_catalog_chain(context, catalog=True)
    _imp(context).object_models()
    return _stage_files(context, node, ["object-models"])


def extract_fragment_models(context, node):
    _ensure_catalog_chain(context, catalog=True)
    _ensure_blueprint_evidence(context)
    _imp(context).fragment_models()
    return _stage_files(context, node, ["fragment-models"])


def run(script_id: str, context, node: dict):
    function = globals().get(script_id)
    if function is None or not callable(function):
        raise ValueError(f"Unknown import script: {script_id}")
    context.check_cancel()
    result = function(context, node)
    context.check_cancel()
    return str(result)
