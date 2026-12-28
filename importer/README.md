# Local game importer

Atlas ships authored extraction tools, not game data. Import reads the
player's own Subnautica or Below Zero installation (read-only) and
generates a private local dataset. The Atlas setup and Import Data
screens build the plan and start the importer; this file is for running
or debugging it directly.

## Entry point

There is one entry point, `importer/orchestrator.py`, driven by one
JSON plan:

```sh
/path/to/private/python importer/orchestrator.py --plan-file PLAN.json
```

`--plan` also accepts inline JSON or a path. `importer/import_game.py`
is the shared extraction library the scripts use; its old command-line
modes were removed in dataset format v2 and running it directly only
prints a pointer here.

A plan names exact work; `importer/registry.json` is the one catalogue
that expands it:

```json
{
  "action": "import",
  "game_id": "subnautica",
  "game": "/path/to/Subnautica",
  "output": "/path/to/atlas/data/subnautica",
  "scratch": "/path/to/atlas/import-work",
  "cancel_file": "/path/to/atlas/import.cancel",
  "tools": {
    "tool_config": "/path/to/atlas/tools/tool-config.json",
    "assetstudio": "/path/to/AssetStudioModCLI.dll",
    "dotnet": "/path/to/dotnet",
    "schema_probe": "/path/to/SchemaProbe.dll",
    "rasterizers": "/path/to/rasterizers",
    "terrain_probe": "/path/to/TerrainProbe.dll"
  },
  "checkboxes": ["map-objects", "crafting"],
  "sections": ["recipes"],
  "artifacts": [{"kind": "grids", "id": "full-1m"}]
}
```

Selection can be `sections`, `artifacts`, `checkboxes`, a
`basic_preset` (`low`, `standard` or `ultra` — shown in Basic Setup as
Low, Standard and High) with `basic_cards`, or a combination. Each
checkbox and preset maps to exact single-purpose scripts under
`importer/scripts/` plus named cached intermediates from the registry.
Prerequisites are intermediates, never sibling sections, so any
selected section imports on its own. Scripts run in-process on
orchestrator threads as a DAG with resource caps; each writes only its
own staging output and the orchestrator owns publishing.

Actions are `import`, `reimport`, `delete` and `status`. `status`
prints one JSON object with the dataset gate and per-section status.
Creating the `cancel_file` stops active work safely. Progress is one
JSON event per stdout line (`job-plan`, `script-progress`,
`section-result`, `section-complete`, `section-failed`, `complete`,
`error`). Exit codes: 0 on success, 1 when any section or artifact
failed, 2 on cancellation with no failures.

Supported inputs are the managed Addressables layouts for Subnautica
(`Build18`) and Below Zero (`Expansion`). Select a game installation
folder, its `*_Data` folder, or the macOS application; `game_id`
checks the selected profile before extraction. Unsupported layouts
fail with a diagnostic rather than importing another cache.

> [!WARNING]
> Importing is not just reading files. Full-terrain import loads game
> assemblies in a helper and calls the game's own voxel mesher, so
> game code can run. Audio import loads the game's native FMOD
> library. Only import from an installation you trust; treat a modded
> install as code execution.

## Dataset format v2

```text
manifest.json                 identity only, format_version 2
sections/<key>/               one published section's files
sections/<key>/section.json   its manifest (the commit record)
map-artifacts/                modular terrain artifacts
<flat files>                  composed runtime view (hardlinks)
```

The flat files are a composed view rebuilt from section manifests;
they are never authoritative. Terrain Grid, Terrain Mesh, Texture
Palette, Texture Mapping and Mesh Depth stay modular under
`map-artifacts/`, each artifact folder carrying an `artifact.json`
manifest. A section publishes atomically, so a failed or cancelled
section keeps its previously published data and does not block
independent sections. Section status is Imported, Partial, Not
Imported, Failed Import or Out of Date (source game or script changed).
Precursor Arch Links and Brine Pools are Unfinished, default off.

Older datasets are incompatible. They are left untouched until a
format-v2 import succeeds into a staging dataset and swaps in; Atlas
opens Basic Setup prefilled for the reimport. Saves, settings,
preferences and markers live outside the dataset and are preserved.

## Dependencies and helpers

`distribution/bootstrap_tools.py` prepares the private Python
environment (NumPy, Pillow and Shapely), AssetStudioMod CLI and the
.NET runtime configuration. Packaged releases bundle their own Python
and ship the helpers prebuilt: the four native terrain rasterizers
(`raster_mesh_depth`, `raster_cave_intervals`, `build_small_caves`,
`build_view_mesh`), SchemaProbe and TerrainProbe (Subnautica plus the
`below-zero/` variant). End users need no C++ compiler or .NET SDK.

Import never compiles helpers. In a source checkout, publish them
explicitly and rerun after pulling helper source changes:

```sh
python3 distribution/republish_helpers.py        # SchemaProbe + rasterizers
python3 distribution/republish_terrain_probe.py  # TerrainProbe, both games
```

SchemaProbe uses the ILSpy decompiler library and Mono.Cecil to read
metadata without executing game code. TerrainProbe is built against
the game's assemblies, which are compile-time references only and are
never copied into a package. A missing or stale helper stops import
with that instruction instead of silently using an old one.

## Notes

- Encyclopedia entries come from the game's `main.unity` scene
  (`PDAData.encyclopedia`) and its referenced images, with titles and
  text from the game's localization keys. No save file is used, and
  online time capsules are not fetched.
- Recipe definitions come from TechData and CraftData; radio
  transcripts from PDAData and localization; event conditions from
  the serialized goal tables and selected runtime implementations.
  Unresolved triggers and coverage limits stay explicit in the
  exported data.
- Item Icons and Event Audio are extracted to private
  `crafting-icons/` and `event-audio/` folders inside the dataset.
  Silent audio cues are marked dynamically, not offered as blank
  audio.
- Texture Palette materials live in `map-artifacts/palette/` and
  Texture Mapping bindings in `map-artifacts/mappings/<mesh>/`, bound
  to the exact mesh by counts and hashes. See
  [docs/TERRAIN_COLOURS.md](../docs/TERRAIN_COLOURS.md) and
  [docs/TERRAIN_IMPORT.md](../docs/TERRAIN_IMPORT.md).
- Generated evidence and decompiled snippets stay in private scratch
  and must not be included in a release. No game file is modified.

## Checks

```sh
python3 -m unittest discover -s importer/tests -v
```

The tests use synthetic layouts and check the registry, dataset
publishing, cancellation, read-only game protection and rejection of
incomplete data. A real import must also be validated against the
installed game before publishing a release.
