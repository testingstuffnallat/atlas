<p align="center">
  <img src="assets/atlas-icon.png" alt="Atlas icon" width="96">
</p>

<h1 align="center">Atlas</h1>

<p align="center">
  An unofficial companion app for Subnautica and Below Zero.
</p>

Atlas contains a map, encyclopedia, crafting calculator, base planner and a few smaller tools, all built from data imported out of your own game installation. The program download does not include any assets so it all must be imported on first launch. All game and save data is read only

> [!NOTE]
> Below Zero works for the 2D map, encyclopedia, crafting, base planning, events and tools. Below Zero saves, the 3D map and map object renders are not enabled yet. Below Zero also has no Saved Bases or Brine Pools, and its Low preset uses full terrain instead of scanner terrain.

<p align="center">
  <img src="docs/screenshots/Map-Object.png" alt="Atlas map coloured by biome, with Data Box locations shown and one selected" width="100%"><br>
  <sub>Map</sub>
</p>

<table>
  <tr>
    <td width="33%" valign="top">
      <img src="docs/screenshots/Map-Terrain.png" alt="Atlas map with terrain textures and the Aurora wreck"><br>
      <sub>Terrain</sub>
    </td>
    <td width="33%" valign="top">
      <img src="docs/screenshots/Encyclopedia.png" alt="Encyclopedia entry for the Reaper Leviathan with its statistics"><br>
      <sub>Encyclopedia</sub>
    </td>
    <td width="33%" valign="top">
      <img src="docs/screenshots/Crafting.png" alt="Crafting plan for the Neptune rocket broken down into raw materials"><br>
      <sub>Crafting</sub>
    </td>
  </tr>
  <tr>
    <td width="33%" valign="top">
      <img src="docs/screenshots/BasePlanning.png" alt="A base being laid out in the 3D base planner"><br>
      <sub>Base Planning</sub>
    </td>
    <td width="33%" valign="top">
      <img src="docs/screenshots/Progression.png" alt="Story progression in Tools, following the Sunbeam radio calls"><br>
      <sub>Progression</sub>
    </td>
    <td width="33%" valign="top">
      <img src="docs/screenshots/Events.png" alt="Events screen showing a story event, its conditions and audio"><br>
      <sub>Events</sub>
    </td>
  </tr>
</table>

- **Map** – Biome and depth layers, smaller caves, terrain textures and overlays. Show locations for objects, items and resources, including possible spawn slots, and inspect object details such as inventory or statistics. Loaded saves can show object icons, base/vehicle/Lifepod floor plans and PDA signals together or separately.
- **Encyclopedia** – PDA entries and images. Item, creature and object information and statistics. Unlock requirements
- **Crafting** – Choose items and quantities, get the raw materials and crafting steps. Can account for what a loaded save already has.
- **Base Planning** – Create a base in 3D and check materials, structural integrity and power requirements. Bases can be saved, shared and exported as textured `.glb` 3D models. Interior placements may be a little buggy.
- **Events** – View what triggers radio messages, story events, and game audio. Might be missing some audio connections.
- **Tools** – Food/Water, Garden, Completion, Base Locations, Progression (Unfinished, off by default), Renewables, Saved Bases, Base Sharing, Blueprints, Power Generation and Commands (console commands extracted from your game, with parameters, allowed values, and Broken/Unregistered tags; descriptions and Broken tags are verified for Subnautica, Below Zero commands are extracted but not yet verified).
- **Saves** – Load a save to see progress, inventories and objects, or bring a saved base into the planner.

## Download

| Platform | Download |
| --- | --- |
| macOS, Apple Silicon | [Atlas-osx-arm64.zip](https://github.com/testingstuffnallat/atlas/releases/latest/download/Atlas-osx-arm64.zip) |
| macOS, Intel | [Atlas-osx-x64.zip](https://github.com/testingstuffnallat/atlas/releases/latest/download/Atlas-osx-x64.zip) |
| Windows, x64 | [Atlas-win-x64.zip](https://github.com/testingstuffnallat/atlas/releases/latest/download/Atlas-win-x64.zip) |
| Linux, x64 | [Atlas-linux-x64.zip](https://github.com/testingstuffnallat/atlas/releases/latest/download/Atlas-linux-x64.zip) |

[All releases, including betas and checksums](https://github.com/testingstuffnallat/atlas/releases)

Windows and Linux packages are built on their native operating systems, but game import and interactive use have not been verified on Windows or Linux yet. Linux needs desktop OpenGL, ALSA, and X11 or Wayland libraries. There is no Linux ARM64 or Windows ARM64 download; Linux ARM64 is covered by tests and tool downloads only.

You do not need to install Python: Atlas bundles it, and can fetch its pinned private Python if the bundled copy cannot be used.

**Upgrading from an older Atlas import:** imported data from before dataset format v2 is incompatible and must be reimported. Atlas opens Basic Setup prefilled with your previous choices, leaves the old dataset untouched until the new import succeeds, and keeps your saves, settings, preferences and markers. Budget the time and disk space for a fresh import.

1. Extract the whole ZIP and keep the files together. Open **Atlas.app** (macOS), **Atlas.exe** (Windows) or **Atlas** (Linux).
2. Point Atlas at your game installation. On macOS, select the whole **Subnautica.app** or **SubnauticaZero.app**, especially for audio import.
3. In Basic Setup, choose a map preset — **Low** (fastest and smallest), **Standard** (the default) or **High** (finest terrain, slowest and largest) — and which feature cards to import, or open Advanced Setup for detailed choices. Setup may download extraction tools, pinned by version and checksum. Anything not selected on startup can be imported later from Import Data.
4. Import runs in the background, with progress at the bottom of the window. First setup needs internet, disk space and can take some time. After that, Atlas works offline.

> [!WARNING]
> Atlas is not notarized by Apple, so macOS may refuse to open it. If you downloaded it from here, move it to Applications and run:
>
> ```sh
> xattr -dr com.apple.quarantine "/Applications/Atlas.app"
> ```
>
> That only removes the quarantine flag from your copy, it does not sign the app.

## Using Atlas

The two game icons floating at the bottom-right switch between Subnautica and Below Zero. Each game keeps its own imported data and settings. Switching does not wait for imports: an import keeps running in the background while you use the other game. Exports, map loads and data deletions still block switching until they finish. A game you have not imported yet shows an import icon instead; clicking it takes you to setup for that game.

Most screens work the same for both games, using that game's data. Some things differ because the games differ: Below Zero has no Aurora or Sea Treader overlays, its map has land/ice and deep-biome views, and its base planner knows about the Control Room for example.

**Base Planning:** left-click places a piece, right-click removes, **R** rotates, **↑/↓** change layer, **Esc** deselects. Undo/redo and copy/cut/paste use Cmd on macOS, Ctrl elsewhere. Plans only save when you save them, as a whole workspace or one base at a time, and can be shared as a single `.atlasplan` file or exported as a textured `.glb` 3D model. The planner ignores terrain and does not reproduce every placement or power rule. Details and known limits: [docs/BASE_BUILDING_RULES.md](docs/BASE_BUILDING_RULES.md), [docs/BASE_PLACEMENT_RULES.md](docs/BASE_PLACEMENT_RULES.md).

**Import Data** imports, replaces or deletes individual sections (Entries, Images, Recipes, Item Icons, Event Audio, map detail), so you only redo what changed. Keep imported data and saves to yourself.

<details>
<summary>Where the Imported Data Folder is</summary>

In a `data` subfolder of:

- macOS: `~/Library/Application Support/Atlas`
- Windows: `%LOCALAPPDATA%\Atlas`
- Linux: `~/.local/share/Atlas` (or your `XDG_DATA_HOME`)

The **Imported Data Folder** choice in Basic Setup and Settings can change this folder. The folder you choose then holds everything Atlas writes, imported data for both games, settings, logs, tools and import work, and nothing is written to the default folder above. Existing files are not moved for you, apart from an older imported dataset in the chosen folder being reorganised into its `data` subfolder.

</details>

### Unfinished features

Off by default under **Settings → Unfinished**: **3D Map**, **Object Renders** (import models first), **Precursor Arches**, **Brine Pools**, **Blueprint Fragments**, **Mesh Depth** ([docs](docs/MESH_DEPTH.md)), **Biome Mesh** ([docs](docs/BIOME_MESH.md)), and **Temperature**. Precursor Arches, Brine Pools and Mesh Depth also need their Unfinished imports. **MCP** ([docs](docs/MCP.md)) is off by default under **Settings → Debug**. These may be laggy or glitchy. **Progression** is also unfinished and off by default: enable it under **Settings → Unfinished → Progression** to show it in Tools. Events import either way.

**Settings → Debug → Prefer IDs** shows TechType or internal IDs and names instead of titles in list items and entries where that identity is available, with numeric IDs in brackets, for example `PrecursorIonCrystal [42]`. It only changes labels, search still matches titles and IDs, and your own names for markers, plans and sites stay as written.

### What import runs

> [!WARNING]
> Importing is not just reading files. Full-terrain import loads game assemblies in a helper and calls the game's own voxel mesher, so game code can run. Audio import loads the game's native FMOD library. Only import from an installation you trust, treat a modded install as code execution.

## Troubleshooting

If an import fails, open **Details** on the progress bar and read the log. Every import keeps its own historical log in `logs/imports` inside the Atlas folder, named by local start time, game, import mode and final status, for example `2026-12-24_23-11-59_subnautica_full_12345-0_complete.log`. `atlas-import.log` in the Atlas folder is only the latest copy and is replaced by the next import. Import logs contain local file paths, including your game installation, so check a log before sharing it. Check you selected the game installation, not a save folder, that you have free disk space, and that downloads are reachable. Audio import needs the complete game installation for your OS. Linux needs desktop OpenGL and audio libraries. Close older copies of Atlas before opening an updated one.

For map or terrain-texture problems, launch Atlas with `--log` to record structured runtime diagnostics (Terrain Grid/Mesh selection, terrain mesh and texture loading, detail tiles, and why the textured map did or did not draw). It appends JSON lines to `atlas-runtime.log` in the Atlas app folder listed above; `--log=<path>` chooses another file. Logging is off by default. The flag turns it on in **Settings → Debug → Runtime Log** and it stays on for later launches until switched off there. The log contains local file paths, so check it before sharing. The same applies to **Settings → Debug → Copy Debug Summary**, which includes your Atlas folder and log path.

If Atlas itself crashes, the panic message is written to `atlas-panic.log` in the Atlas folder listed above (each crash replaces the previous one). Check it before sharing, as it can contain local file paths.

## Build from source

You need [Rust](https://rustup.rs/) to compile Atlas. You do not need to install or select Python: Atlas finds a compatible installed Python when one exists, otherwise it downloads its pinned private Python during tool setup. No game files are needed to compile, but a source build still needs a data import before it can show game content. Import never compiles helpers: before first import, build Atlas, run `./target/release/atlas --prepare-python` (Windows: `.\target\release\atlas.exe --prepare-python`), then run `distribution/republish_helpers.py` with the Python path written to `tools/python-path.txt` in the Atlas folder (needs a C++17 compiler and the [.NET 8 SDK](https://dotnet.microsoft.com/download/dotnet/8.0)). Rerun it after pulling helper source changes. Packaged releases include helpers prebuilt and bundle their own Python.

```sh
cargo build --release --locked   # binary in target/release/
cargo test --locked
```

For faster local testing builds, use the `fast` profile instead. It skips link-time optimisation, compiles with more parallel codegen units and incremental compilation, and keeps the binary unstripped, so the final compilation stage is much quicker. The trade-off is a larger binary that runs somewhat slower than a release build, so it is for testing only: GitHub tests and releases keep using the standard release compilation above.

```sh
cargo build-fast        # alias for: cargo build --profile fast --locked
./target/fast/atlas     # macOS and Linux
```

On Windows:

```powershell
cargo build-fast
.\target\fast\atlas.exe
```

`cargo run-fast` builds and runs in one step. The first fast build still compiles every dependency under the new profile, so it may not be quicker than a release build; later rebuilds after small changes are where it saves time.

<details>
<summary>Per-platform notes</summary>

- **macOS:** install Xcode Command Line Tools (`xcode-select --install`).
- **Windows:** MSVC toolchain with Visual Studio Build Tools (Desktop development with C++). Normal PowerShell is fine; without the Windows SDK the exe is built without an embedded icon. Atlas ignores Microsoft Store Python aliases and sets up Python automatically.
- **Linux (Ubuntu/Debian):** `sudo apt-get install -y build-essential pkg-config libx11-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev libasound2-dev`

</details>

<details>
<summary>Republishing TerrainProbe</summary>

Full-terrain import uses TerrainProbe, a small helper built against the game's assemblies. Source builds normally download the pinned helper automatically on first import, so you only need this after changing TerrainProbe's source (or if that download is stale). An existing `importer/TerrainProbe/published/` is checked against the TerrainProbe source (hash stamp, then modification time): a stale helper is re-downloaded when the pinned helper matches the source, and otherwise import stops and tells you to republish rather than silently using the old helper.

You need the [.NET 8 SDK](https://dotnet.microsoft.com/download/dotnet/8.0) and the game installed. The script finds the Subnautica and SubnauticaZero Steam installs (only those exact game folders, never other Unity games), builds both profiles, and checks the outputs:

```sh
# Use the Python path from tools/python-path.txt after --prepare-python:
<python-from-python-path.txt> distribution/republish_terrain_probe.py
```

If a game is installed somewhere unusual, pass `--subnautica-managed PATH` or `--below-zero-managed PATH` with its `Managed` folder. To do it by hand instead, `GameManaged` points at the game's `Managed` folder; on macOS with Steam that is:

- Subnautica: `~/Library/Application Support/Steam/steamapps/common/Subnautica/Subnautica.app/Contents/Resources/Data/Managed`
- Below Zero: `~/Library/Application Support/Steam/steamapps/common/SubnauticaZero/SubnauticaZero.app/Contents/Resources/Data/Managed`

```sh
dotnet publish importer/TerrainProbe -c Release \
  -p:GameManaged="$HOME/Library/Application Support/Steam/steamapps/common/Subnautica/Subnautica.app/Contents/Resources/Data/Managed" \
  -o importer/TerrainProbe/published
dotnet publish importer/TerrainProbe -c Release -p:GameProfile=BelowZero \
  -p:GameManaged="$HOME/Library/Application Support/Steam/steamapps/common/SubnauticaZero/SubnauticaZero.app/Contents/Resources/Data/Managed" \
  -o importer/TerrainProbe/published/below-zero
```

Each output folder should contain only `TerrainProbe.dll`, `TerrainProbe.deps.json` and `TerrainProbe.runtimeconfig.json`. The game assemblies are compile-time references only; never copy them into `published/`, a package or a release.

For a release, maintainers also publish those six files as a new `Atlas-TerrainProbe.zip` in a build-tools prerelease and update the tag and hashes in `distribution/build-tools.json`; see [docs/RELEASING.md](docs/RELEASING.md).

</details>

Packaging and releases: [docs/RELEASING.md](docs/RELEASING.md). Targeted rules and explicit references: [docs/TARGETED_RULES.md](docs/TARGETED_RULES.md).

## Credits and license

Subnautica and Below Zero belong to Unknown Worlds Entertainment. Atlas is unofficial and not affiliated with Unknown Worlds. No game content is included.

Atlas's own code is MIT licensed (see [LICENSE](LICENSE)). Third-party components keep their own licences; see [distribution/THIRD_PARTY_NOTICES.md](distribution/THIRD_PARTY_NOTICES.md) and the THIRD-PARTY folder in release packages.
