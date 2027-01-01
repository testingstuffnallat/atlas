<p align="center">
  <img src="assets/atlas-icon.png" alt="Atlas icon" width="96">
</p>

<h1 align="center">Atlas</h1>

<p align="center">
  An unofficial companion app for Subnautica and Below Zero.
</p>

Atlas contains a map, encyclopedia, crafting calculator, base planner and a few smaller tools, all built from data imported out of your own game installation. The program download does not include any assets so it all must be imported on first launch. All game and save data is read only.

> [!NOTE]
> Below Zero support lacks the extensive testing of the regular Subnautica side so there may be more inaccuracies and issues, but it does support most of the features Subnautica does, except certain unfinished features.

<p align="center">
  <img src="docs/screenshots/Map-Object.png" alt="Atlas map coloured by biome, with Data Box locations shown and one selected" width="100%"><br>
</p>

<table>
  <tr>
    <td width="33%" valign="top">
      <img src="docs/screenshots/Map-Terrain.png" alt="Atlas map with terrain textures and the Aurora wreck"><br>
    </td>
    <td width="33%" valign="top">
      <img src="docs/screenshots/Encyclopedia.png" alt="Encyclopedia entry for the Reaper Leviathan with its statistics"><br>
    </td>
    <td width="33%" valign="top">
      <img src="docs/screenshots/Crafting.png" alt="Crafting plan for the Neptune rocket broken down into raw materials"><br>
    </td>
  </tr>
  <tr>
    <td width="33%" valign="top">
      <img src="docs/screenshots/BasePlanning.png" alt="A base being laid out in the 3D base planner"><br>
    </td>
    <td width="33%" valign="top">
      <img src="docs/screenshots/Progression.png" alt="Story progression in Tools, following the Sunbeam radio calls"><br>
    </td>
    <td width="33%" valign="top">
      <img src="docs/screenshots/Events.png" alt="Events screen showing a story event, its conditions and audio"><br>
    </td>
  </tr>
</table>

- **Map** – Biome and depth layers, smaller caves, terrain textures and overlays. Show locations for objects, items and resources, including possible spawn slots, and inspect object details such as object data and statistics.
- **Crafting** – Add any number of any item to tally up the total resources at every stage of crafting all the way down to the total raw resources.
- **Base Planning** – Create a base in 3D and check required materials, structural integrity and power requirements. Bases can be saved, shared, and exported as textured `.glb` 3D models. Interior placements may be a little buggy.
- **Tools** – Food/Water, Garden, Completion, Base Locations, Progression (Unfinished, off by default), Renewables, Saved Bases, Base Sharing, Blueprints, Power Generation and Commands (console commands extracted from your game, with parameters, allowed values, and Broken/Unregistered tags; descriptions and Broken tags are verified for Subnautica, Below Zero commands are extracted but not yet verified).
- **Encyclopedia** – Complete catalogue of PDA entries, images, and audio, item, creature and object information and statistics, and detailed unlock requirements
- **Events** – View what triggers radio messages, story events, and game audio. Less relevant for regular players than the other tools.
- **Saves** – Load a save to see progress, inventories and objects, or bring a saved base into the planner. Bases, vehicles, and the player are all shown on the map as well with detailed views allowing inspection of storage components and individual base pieces in bases and cyclops'.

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

1. Extract the whole ZIP and keep the files together. Open **Atlas.app** (macOS), **Atlas.exe** (Windows) or **Atlas** (Linux).
2. Point Atlas at your game installation. On macOS, select the folder containing **Subnautica.app** or **SubnauticaZero.app**.
3. In Basic Setup, choose a map preset (Low, Standard, or High) and which features to include, or open Advanced Setup for more detailed choices. The default selection is recommended for almost every use case. Setup may download extraction tools, pinned by version and checksum. Anything not selected on startup can be imported later from Import Data.
4. Import runs in the background allowing you to use any imported features while others finish, with progress at the bottom of the window. First setup needs internet, disk space and can take some time. After that, Atlas works offline.

> [!WARNING]
> Atlas is not notarized by Apple, so macOS may refuse to open it. If you downloaded it from here, move it to Applications and run:
>
> ```sh
> xattr -dr com.apple.quarantine "/Applications/Atlas.app"
> ```
>
> That only removes the quarantine flag from your copy, it does not sign the app.

## Using Atlas

Atlas separates Subnautica and Below Zero via the game switcher in the bottom right, and because of this, each game requires a separate import which can be completed at any time and can be run in the background. This also separates any saved bases, recipe or progression between games.

Most screens work the same for both games, using that game's data. Certain unfinished features, namely the 3D Map and Save Loading, do not work in Below Zero at the moment.

**Map** contains several overlays and options for displaying essentially anything from the game that you require. All placed objects and spawn slots are loaded into the program from game data and can be used to find things such as PDAs, Data Boxes, Fragments, Resources, and Fauna among other things. Object and slot data also contain technical details including the chance of each resource spawning in any given slot, providing very precise details if you require it.

**Base Planning** imports base pieces and placement rules directly from your game installation, and hence is by design as accurate as possible, providing detailed power generation and integrity rules. Floor plans of individual base pieces and their connectors, alongside interior and exterior pieces, are rendered from game assets as well, and hence provides a realistic base footprint visible in both the Base Planner and on the map. Bases can be shared via an .atlasplan file, or can be exported as 3D models.

**Global Search** can be shown with Ctrl/Cmd+K and can be used to search across every screen for essentially every item, bringing you to the correct location for what you select. You can use keywords such as Craft, Inspect, Show, Enable, Place, and more, alongside parameters where supported, allowing combinations such as "Craft 20 Cyclops" if you'd ever want to do that for any reason. Global Search can also toggle any Atlas settings and perform actions through switching to the secondary results via tab. Can take a few secs to index on first use but after that it is instant.

**Import Data** imports, replaces or deletes individual sections (Entries, Images, Recipes, Item Icons, Event Audio, map detail), so you only redo what changed. Keep imported data and saves to yourself.

<details>
<summary>Where the Imported Data Folder is</summary>

In a `data` subfolder of:

- macOS: `~/Library/Application Support/Atlas`
- Windows: `%LOCALAPPDATA%\Atlas`
- Linux: `~/.local/share/Atlas` (or your `XDG_DATA_HOME`)

The **Imported Data Folder** choice in Basic Setup and Settings can change this folder. The folder you choose then holds everything Atlas writes, imported data for both games, settings, logs, tools and import work, and nothing is written to the default folder above. Existing files are not moved for you, apart from an older imported dataset in the chosen folder being reorganised into its `data` subfolder.

</details>

### Unfinished Features

Off by default under **Settings → Unfinished**: **3D Map**, **Object Renders** (import models first), **Precursor Arches**, **Brine Pools**, **Blueprint Fragments**, **Mesh Depth** ([docs](docs/MESH_DEPTH.md)), **Mesh Depth GPU** (desktop 2D prototype under Mesh Depth, no sidecar needed), and **Temperature**. Precursor Arches, Brine Pools and Mesh Depth also need their Unfinished imports. **MCP** ([docs](docs/MCP.md)) is off by default under **Settings → Debug**. These may be laggy or glitchy. **Progression** is also unfinished and off by default: enable it under **Settings → Unfinished → Progression** to show it in Tools. Events import either way.

### Debug Settings

There are a variety of debug settings used for testing features, some users may find these useful. These include:
- A locally hosted web map which can allow using Atlas' Map on any device with a web browser on the same network.
- Fine control of the depth map appearance with a number of presets
- MCP for AI control of Atlas

Though these and the other settings there are also not polished features, please submit issues if you run into any serious issues with them.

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
