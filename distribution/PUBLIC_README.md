# Atlas

Atlas is an unofficial Subnautica companion featuring an **Interactive Map**, **Detailed Encyclopedia**, **Base Planning**, a **Raw Materials and Crafting Calculator**, and **Save Data Importing**.

**No Subnautica content is included.** You must own and install the original game, then import its data into Atlas. Below Zero is supported for the 2D map, encyclopedia, crafting, base planning, events and companion tools. Atlas reads your game and save files without changing them.

- **Interactive Map:** explore surface and cave layers, find objects and possible spawn locations, add markers, and export maps.
- **Detailed Encyclopedia:** browse PDA entries and images, game-reference information, statistics, and unlock requirements.
- **Base Planning:** plan bases in 3D, connect rooms, add components, and track materials, structural integrity, and power. Save whole plans or individual bases and estimate power storage over day/night cycles.
- **Raw Materials and Crafting Calculator:** select multiple items and quantities, expand recipes down to raw materials, and follow synchronized checklists. Optionally subtract supplies from an imported save.
- **Tools:** plan food and gardens, track completion, compare base locations, follow story progression, look up renewables, plan blueprint unlocks and calculate reactor fuel. Share base designs in one `.atlasplan` file.
- **Saved bases:** bring supported base rooms and fittings from a save into the Base Planner. Atlas lists any pieces that cannot be reconstructed.
- **Save Data Importing:** view saved objects, inventories, player locations, and progression alongside the imported game information. Saves are read-only.

## Download and set up

Choose a download for your computer:

| Platform | Download |
|---|---|
| macOS — Apple Silicon (M1 and newer) | [Download](https://github.com/testingstuffnallat/atlas-downloads/releases/latest/download/Atlas-osx-arm64.zip) |
| macOS — Intel | [Download](https://github.com/testingstuffnallat/atlas-downloads/releases/latest/download/Atlas-osx-x64.zip) |
| Windows — x64 | [Download](https://github.com/testingstuffnallat/atlas-downloads/releases/latest/download/Atlas-win-x64.zip) |
| Linux — x64 | [Download](https://github.com/testingstuffnallat/atlas-downloads/releases/latest/download/Atlas-linux-x64.zip) |

[All releases and checksums](https://github.com/testingstuffnallat/atlas-downloads/releases)

1. Download the ZIP for your computer.
2. Extract the entire ZIP. Open **Atlas.app** on macOS, **Atlas.exe** on Windows, or **Atlas** on Linux. Keep the application and its accompanying files together.
3. Select your installed Subnautica folder. On macOS, select the complete **Subnautica.app**, especially if you want to import audio.
4. Choose what to import and allow setup to download any required tools. Start with a lower-detail map for a quicker import.
5. Start the import. You can return to the other tabs while it runs; progress appears at the bottom of the window.

Initial setup needs an internet connection, free disk space, and time to process your game files. More detailed maps take longer and use more storage. After importing, Atlas can be used offline.

### Opening Atlas on macOS

> [!WARNING]
> Atlas is not notarized by Apple. If macOS says it cannot verify the app, first confirm you downloaded it from this page. Move it to Applications, then run this in Terminal:
>
> ```sh
> xattr -dr com.apple.quarantine "/Applications/Atlas.app"
> ```
>
> Then open Atlas again. If it is elsewhere, replace the path with its actual location. This removes the downloaded-file quarantine flag for that copy of Atlas; it does not sign or notarize it.

### What import executes

Atlas does not change your game or save files, but importing is not purely
passive reading. SchemaProbe reads game metadata without executing game code.
Full-terrain import, however, loads game assemblies in the TerrainProbe helper
and calls the game's own voxel mesher in-process, so game static constructors
can run. Event-audio import loads the game's native FMOD library. Treat a
modded or untrusted game installation as code execution during import, and only
import from an installation you trust. Downloaded extraction tools are pinned
by version and checksum before they are run.

## Using Atlas

- **Map:** choose a biome or cave layer, search for objects, and enable the overlays you want. Possible spawn slots are not guaranteed object locations. Add personal markers or export a map as a PNG.
- **Detailed Encyclopedia:** browse collapsible PDA categories, read entries and view images. The game reference adds available item properties and unlock information.
- **Raw Materials and Crafting Calculator:** select items and quantities, then check off the required materials. The crafting-step list and material hierarchy stay in sync.
- **Base Planning:** build a 3D plan, manage interiors and components, review material, integrity and energy requirements, and save or combine bases.
- **Events:** browse radio messages and story events, their requirements, and imported audio. Expect spoilers.
- **Saves:** load a save folder to see available progress, inventories and saved objects. Use **Load / Refresh** after saving in-game. Atlas never edits the save.
- **Settings:** adjust text and marker sizes, object labels, and the game-data storage folder.

## Screenshots

Screenshots show locally imported game data. Game assets are not included in the application downloads. Click a thumbnail to view it at full size.

<table style="table-layout: fixed; width: 100%;">
<tr>
<td width="33%" align="center"><strong>Interactive Map</strong><br><a href="https://testingstuffnallat.github.io/atlas-downloads/screenshots/map-biomes.png"><img src="https://testingstuffnallat.github.io/atlas-downloads/screenshots/map-biomes.png" alt="Interactive Map" width="100%"></a></td>
<td width="33%" align="center"><strong>Terrain textures</strong><br><a href="https://testingstuffnallat.github.io/atlas-downloads/screenshots/map-terrain.png"><img src="https://testingstuffnallat.github.io/atlas-downloads/screenshots/map-terrain.png" alt="Terrain textures" width="100%"></a></td>
<td width="33%" align="center"><strong>Detailed Encyclopedia</strong><br><a href="https://testingstuffnallat.github.io/atlas-downloads/screenshots/encyclopedia.png"><img src="https://testingstuffnallat.github.io/atlas-downloads/screenshots/encyclopedia.png" alt="Detailed Encyclopedia" width="100%"></a></td>
</tr>
<tr>
<td width="33%" align="center"><strong>Base Planning</strong><br><a href="https://testingstuffnallat.github.io/atlas-downloads/screenshots/base-planning.png"><img src="https://testingstuffnallat.github.io/atlas-downloads/screenshots/base-planning.png" alt="Base Planning" width="100%"></a></td>
<td width="33%" align="center"><strong>Materials and Crafting</strong><br><a href="https://testingstuffnallat.github.io/atlas-downloads/screenshots/crafting.png"><img src="https://testingstuffnallat.github.io/atlas-downloads/screenshots/crafting.png" alt="Materials and Crafting" width="100%"></a></td>
<td width="33%" align="center"><strong>Events and Radio</strong><br><a href="https://testingstuffnallat.github.io/atlas-downloads/screenshots/events-radio.png"><img src="https://testingstuffnallat.github.io/atlas-downloads/screenshots/events-radio.png" alt="Events and Radio" width="100%"></a></td>
</tr>
</table>

Existing users can import **Import data → Tools → Farming, food and resource renewal** for the new food and resource tables. Missing reference inputs are prepared automatically. Refresh a loaded save to read its crafting supplies. Temperature and power forecasts are estimates; scanner slots show possibilities rather than guaranteed spawns.

## Manage imported data

Use **Import data** to import, replace or delete individual sections. Entries, images, recipes, icons and audio can be managed separately. Under **Map → Map imports**, manage each map detail and its textures. Imports and PNG exports can run in the background and be queued.

Choose **Settings → Import data storage** to use another storage folder. Changing this setting does not move existing files: copy your imported data to the new location first if you want to keep it.

By default, Atlas stores its files here, with imported content in the `data` subfolder:

- macOS: `~/Library/Application Support/Atlas`
- Windows: `%LOCALAPPDATA%\Atlas`
- Linux: `~/.local/share/Atlas` (or your configured `XDG_DATA_HOME`)

**Keep imported data and saves private. Share the application download, not your generated game-content folder.**

## Unfinished features

These features are experimental and disabled by default. Enable them individually under **Settings → Unfinished**:

- **3D Map:** move around and rotate the terrain, including cave views. Choose Orbit or First person controls.
- **Object renders:** display models of the Aurora, alien/Degasi bases, wrecks, lifepods and static props. Enabling this reveals **Map layer → Object renders**. Import the matching models and textures in Import data first. The same options are available for PNG exports.
- **Alien arches:** show arches and their links under **Map layer → Overlays**, after importing the relevant world data.

Rendering, textures and cave cutaways may be incomplete or incorrect, and these features can use substantial memory. The regular filled Aurora overlay does not require them. All models and textures must still come from your own game installation.

## Troubleshooting

If an import fails, open **Details** in the progress bar and check the log. Confirm you selected the installed game rather than a save folder, have enough free space, and can reach the download sites. Audio import needs the complete game installation for your operating system.

Windows and Linux packages are built on those platforms, but game imports and interactive use have not yet been verified there. Linux needs desktop graphics/OpenGL and audio libraries. Close older copies before opening an updated Atlas.

## Credits and third-party software

Subnautica belongs to Unknown Worlds Entertainment. Atlas is an unofficial companion. It does not include game files, extracted maps, models, textures, dialogue, music or saves.

Release packages include third-party licences and dependency notices in **THIRD-PARTY**. Setup retains notices for separately downloaded tools. Keep these files with the application.


## License

Atlas is unofficial and not affiliated with Unknown Worlds Entertainment. No game content is included.

Atlas's own code is licensed under the MIT License; keep the license and copyright notice with copies. Third-party components retain their own licences; see the third-party notices included with the application.

Settings and default data now live in the **Atlas** application-data folder. Close older copies before updating. An existing legacy folder is renamed when no Atlas folder exists; folders are never merged. Custom data locations remain selected. If the old folder cannot be renamed, Atlas keeps using it to preserve access to your data.
