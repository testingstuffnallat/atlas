# Local game importer

The distribution contains authored extraction tools, not Subnautica maps, meshes,
textures, assemblies, exported object tables, or decompiled game source. Import
reads a user's installed game and generates a private local runtime cache. The
Atlas setup screen selects the installation and starts this importer.

Supported inputs are the managed Addressables layouts for original Subnautica
(`Build18`) and Below Zero (`Expansion`). Select an installation folder, its
`*_Data` folder, or the macOS application. `--game-id subnautica|below-zero`
checks the selected profile before extraction. Below Zero current PDA and story
references are resolved through GameDataV2; original-only datasets are omitted.
The platform-specific populated `Standalone*` bundle directory is discovered.
Unsupported layouts fail with a diagnostic rather than importing another cache.

## Dependencies

Use `distribution/bootstrap_tools.py` to prepare the private Python environment,
AssetStudioModCLI and .NET runtime configuration. Python dependencies are numpy,
Pillow and shapely. Releases contain four native terrain rasterizers
(`raster_mesh_depth`, `raster_cave_intervals`, `build_small_caves` and
`build_view_mesh`) and the published SchemaProbe and TerrainProbe helpers;
end users do not need a C++ compiler, .NET SDK, ILSpy application or ILSpy
MCP server. SchemaProbe uses the ILSpy decompiler library and Mono.Cecil to
read metadata without executing game code.

Atlas itself never compiles helpers during import: setup requires the
prebuilt processors (packaged releases) or ones published explicitly in a
source checkout, and stops with that instruction when they are missing or
stale. For a developer checkout, publish SchemaProbe
and the C++17 rasterizers explicitly with the .NET 8 SDK and a C++17 compiler,
and rerun after pulling helper source changes:

```sh
python3 distribution/republish_helpers.py
```

Only this standalone importer, run directly without `--rasterizers`,
falls back to compiling the C++17 tools using clang++, g++ or c++.
Windows releases should provide the prebuilt processors.

## Command line

```sh
/path/to/private/python importer/import_game.py \
  --game "/path/to/Subnautica" \
  --output "/path/to/private/atlas/data" \
  --tool-config "/path/to/tools/tool-config.json"
```

Explicit overrides are `--assetstudio DLL`, `--dotnet EXECUTABLE`,
`--schema-probe DLL`, and `--rasterizers DIRECTORY`. Configuration keys are
`assetstudio`, `dotnet`, `schema_probe`, and `rasterizers`; `python` identifies the
interpreter used by the caller. Paths containing spaces must be quoted by a
shell caller.

Each stdout line is a JSON progress event. `event` is `progress`, `complete`,
`cancelled`, or `error`; `stage` and `message` describe the current operation.
Success exits 0, cancellation exits 2, and failures exit 1. Create the file passed
with `--cancel-file PATH` to stop active child processes safely. Detailed tool
output is retained in the output sibling `<name>.import-work/import.log`.

A dataset that fails validation is never activated. A full import validates
the selected game's required runtime files (27 for Subnautica, 21 for Below
Zero; see `REQUIRED_FILES` and `required_files()` in `import_game.py`),
references, binary lengths and cave intervals, writes SHA-256 hashes into
`manifest.json`, then replaces the final cache. Partial caches are supported:
a section import validates and replaces only its own dataset. Failure or
cancellation preserves the previously published data. Scratch exports can be
reused only when the game fingerprint matches; reusable model/texture caches
are retained after success to speed up reimports. The four most recent terrain
variants are also retained in `data.import-work/build/work/terrain-cache/`;
source, quality and processor changes invalidate them. Other temporary exports are removed; `--keep-work` retains all temporary files for diagnosis. These private caches live under `<name>.import-work/build/work/encyclopedia-*` and are invalidated when the selected game fingerprint changes.
No game file is modified. Generated evidence and decompiled snippets remain in
private scratch and must not be included in a release.

## Checks

```sh
python3 -m unittest discover -s importer/tests -v
```

The tests use synthetic layouts and check folder resolution, cancellation,
read-only game protection and rejection of incomplete caches. A real import must
also be validated against the installed game before publishing a release.

## PDA encyclopedia

Full imports also extract `PDAData.encyclopedia` from the installed game's
`main.unity` scene and its referenced Texture2D images. Category paths come from
that array; English labels, entry titles and text come from the game's
`EncyPath_`, `Ency_` and `EncyDesc_` localization keys. The viewer alphabetizes
siblings by their localized labels, as the game's encyclopedia screen does.
No save file is used: all authored entries are available, including story entries.
Online player time capsules are not authored entries and are not fetched.

To add the encyclopedia to an existing cache without rebuilding terrain, use the
same import command with `--encyclopedia-only`. The selected assembly must match
the cache's source assembly. This builds a sibling cache, retains all existing
map data, records JSON/image hashes in the manifest, and activates it only after
image decoding and entry validation succeed. Failure preserves the current cache.

`encyclopedia.json` has `schema_version: 1`, `language: "English"` and `entries`.
Each entry contains `id`, `title`, `category` (localized path segments),
`category_ids` (original path segments), `body`, `kind` and, when present,
`image` (a safe relative PNG path under `encyclopedia-images/`). Texture PPtr IDs
are resolved within PDAData's source serialized file, rather than by name alone.

## Crafting and Events

Imports run through `importer/orchestrator.py --plan-file PLAN.json`. Each checkbox or Basic preset maps to exact single-purpose scripts under `importer/scripts/` plus named cached intermediates; prerequisites are intermediates, never sibling sections. SchemaProbe reads CraftData and requested story types as metadata without executing game code.

> [!WARNING]
> Full-terrain import loads game assemblies and calls the game voxel mesher in-process, and event-audio import loads the native FMOD library, so a modded installation should be treated as code execution during import.

Recipe definitions come from TechData and CraftData. Radio transcripts come from PDAData and localization. Event conditions and effects come from the serialized goal tables and selected runtime implementations. Unresolved initiating triggers and coverage limits remain explicit in the exported event reference.

Crafting imports also export the Items SpriteAtlas to private `crafting-icons/` PNGs. Events imports resolve serialized PDA/FMOD references and associated runtime music, then use the installed game’s native FMOD library to render private `event-audio/` WAVs without opening an audio device. The managed binding supplies the ABI version. Depth-gated previews record their parameter values; silent cues are marked dynamically and are not offered as blank audio. These media folders are included in cache hashes and excluded from release/source archives.

Dataset format is version 2. Each section publishes atomically to `sections/<key>/` with a `section.json` manifest (script, fingerprint, source-game fingerprint, file sizes and hashes); the flat files at the dataset root are a composed runtime view, never authoritative. Map grids, meshes, palette, mappings and Mesh Depth stay modular under `map-artifacts/`. Older datasets are incompatible: Atlas opens Basic Setup prefilled, leaves the old dataset untouched until a version 2 import succeeds, and preserves saves, settings, preferences and markers outside the dataset. Status is Imported, Partial, Not Imported, Failed Import or Stale (source game or script changed). Alien Arch Links and Brine Pools are Unfinished, default off. Personal state is stored outside this folder.

## Optional terrain materials

Source rules, appearance, verification figures and runtime diagnostics are in
[docs/TERRAIN_COLOURS.md](../docs/TERRAIN_COLOURS.md).

Map Textures imports the shared Texture Palette; Texture Mapping is per Terrain Mesh and auto-includes that mesh and the palette. Mini2 Scanner Mesh has no Texture Mapping. Palette materials/PNGs live in `map-artifacts/palette/`; mapping
bindings live in `map-artifacts/mappings/<mesh>/` and bind to the exact mesh
through vertex/index counts, SHA-256, FNV-1a fingerprint and the palette
material-type fingerprint. Replacing the mesh regenerates or invalidates its
mapping as confirmed; deleting the palette keeps mappings but makes textured
rendering unavailable. Missing source octrees are recorded as neutral type 0.

Both map views project the extracted textures from world position and blend
material membership over triangles. The 2D view renders the same mesh from above;
cave views cut roofs above the selected floor. This is an albedo preview, without
separate scene objects or animated game rendering effects. Texture deletion and
replacement reload independently and do not invalidate the core map cache.

Terrain imports use isolated mesher workers automatically (CPU count minus
two, up to eight, each with a bounded prefetch queue); pass
`--terrain-workers 1` for a single mesher or choose one to eight workers. No
terrain detail is reduced by the speed optimizations. Completed terrain variants
are verified and reused on matching reimports; remove the private `terrain-cache`
folder to force fresh extraction. See [terrain import](../docs/TERRAIN_IMPORT.md)
for ownership, invalidation and benchmark details.


Below Zero full-terrain imports use the authored helper at
`terrain-probe/below-zero/TerrainProbe.dll`. Publish that variant with
`-p:GameProfile=BelowZero -p:GameManaged="<Below Zero Managed>"`; publish the
original helper without GameProfile into the parent directory. Both use compile-time
game references with `Private=false`. Packaging copies only the three authored
runtime files per variant, excluding game DLLs. Below Zero’s 3D viewer and Map
Object Renders are deferred; terrain meshes remain an internal input to its 2D map.
