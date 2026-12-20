# Full Below Zero support: investigation and implementation design

> Historical design document, kept for the investigation evidence. Below Zero support has since shipped (see the status list below and the README for current behaviour); statements in future tense describe the plan at the time, not current limitations.

Reviewed 8 November 2026 against Atlas and both installed managed macOS builds.
The analysis below records the investigation before implementation.

Implementation status (8 November 2026):

- Shared Map, Encyclopedia, Crafting, Base Planning, Tools and Events navigation
  now serves both isolated game profiles. Original Subnautica storage is preserved.
- Below Zero uses current GameDataV2/PDADataV2 and source-qualified dependencies,
  including binary Addressables catalogs. Imported story branches, ordering,
  signals, blueprint grants and audio feed the shared tools.
- World metadata supplies Below Zero layer and cave names. Terrain origin is
  verified from the authored scene. Separate authored terrain helpers cover the
  two incompatible meshing interfaces without distributing game assemblies.
- Builder data includes Below Zero pieces, Control Room power gates and optional
  explicit charging capacity. Saved/shared Atlas base designs carry game identity.
- Game switching replaces profile screens in the existing window. Immutable map
  and catalog caches and storage roots are isolated per game; audio and GPU
  resources are released before the new profile is displayed.
- Saves, the 3D world map and Map Object Renders remain deferred. Original-only
  Aurora/lifepod/Sea Treader/mask data are neither required nor fabricated for BZ.
- The original investigation below records its historical evidence and limitations;
  implementation verification is recorded privately in `artefacts/below-zero-review/parity/`.

## Conclusion

Use one Atlas application and common extraction/rendering/calculation engines,
with explicit game profiles and narrow per-game adapters. The shared foundation
is real: existing tools successfully read Below Zero metadata, prefab data,
world-object records and crafting recipes. Full support still requires replacing
Subnautica-specific world assumptions, separating user state, and handling Below
Zero's different story, vehicles, cold/weather and base-power behavior.

A second copy of the application would duplicate fixes. A path-only switch would
accept data that existing viewers and calculations interpret incorrectly.

## Evidence and scope

Selected Below Zero application:
the maintainer's Steam `SubnauticaZero.app` install.
Both installations were read-only. Exports are private under
`artefacts/below-zero-review/`, which remains ignored by Git. Tools used: REA
6.5.0, ILSpy CLI 11.2, existing SchemaProbe and AssetStudioModCLI 0.19.0.
No new download was necessary. No game process was launched, save changed, full
world imported, or application feature implemented.

| Check | Original Subnautica | Below Zero |
| --- | --- | --- |
| Managed assembly SHA-256 | `457b7e6f6130d35827e097e6185fe9e74771ae405966c6425ab5cf8a9cee595d` | `c9e80db184eba0e1abdb69b1a1776dd3600e6e43c82361d2cfc9cda26ac4dfb0` |
| Terrain world folder | `Build18` | `Expansion` |
| World index dimensions | 4096 × 3200 × 4096 | Same |
| Tree grid / tree size / batch grid | 128 × 100 × 128 / 32 / 5 × 5 × 5 | Same |
| Sample compiled terrain version | 4 | 4 |
| Biome-map file bytes | 1,048,578 | Same |
| Sample battery bundle Unity revision | 2019.4.36f1 | Same |
| Addressables bundles | 5,467 | 14,633 |
| TechType members | 793 | 1,154 |

There are 791 shared TechType names with identical numeric IDs. Two numeric IDs
have different names across the enums. Use each game's own enum, names and
recipes even where most IDs agree. Class inventory has 2,211 shared records,
including compiler-generated nested classes; this is not a percentage of reusable
code or proof of equivalent implementations.

Verified smoke checks, using unchanged existing tools:

- SchemaProbe completed for both game assemblies.
- AssetStudio read a Below Zero battery bundle and exported 11 MonoBehaviours.
- The existing recipe extractor produced 403 entries, 338 with ingredients;
  146 entries were marked legacy. Counts do not prove live-game availability.
- The existing bounded object-tree decoder consumed all bytes in 20 small
  Below Zero batch files and the 12 largest batch files. The larger sample
  contained 295 objects. This is not a complete world/cell/save validation.
- The prefab database length decoder read all 5,882 Below Zero records exactly.
- The current importer rejected Below Zero because its required Build18 path
  does not exist. This is expected with current support restrictions.

Evidence files: `review-summary.json`, both `*-identity.json`, layout/type
inventories, `techtype-comparison.json`, `schema-probe.log`, `assetstudio.log`,
`techdata-export.log`, `recipes.json`, both batch smoke reports and focused
class decompilations. Decompiled code and exported game data stay out of releases.

## Architecture to introduce first

### Explicit game identity and isolated profiles

Introduce a serialized `GameId` (`subnautica`, `below_zero`) and an active
`GameProfile` describing installation, data directory, state directory, selected
world/story version, source fingerprints and capabilities.

Suggested storage layout under a chosen Atlas storage root:

- `games/subnautica/data/` and `games/below_zero/data/`
- `games/<game>/state/`: markers, checklists, completion, last save, planner
  workspace/library, map preferences, crafting stock choices and import path
- shared authored tools/runtime downloads, with versioned extraction caches

Include `game_id`, schema/adapter versions, world ID, source assembly hashes,
selected story dataset and layer definitions in the manifest. Stamp derived
recipes, saves, plan exports and other independently opened files with identity
where needed. Reject cross-game operations before resolving an item or piece ID.
For `.atlasplan`, require matching game identity; an explicit future converter
may report and convert compatible pieces, but normal Add must not silently do so.

`src/storage.rs`, `src/assets.rs` and catalog helpers in `src/lib.rs` use process
OnceLocks; the asset store explicitly requires restart to change datasets.
Initially switch profiles through a controlled application restart. This provides
full access to both games without retaining a second world's large cache in RAM.
Persist current user work and block switching until workers finish or cancel.
Hot switching is optional later work requiring removal of process-global stores
and complete cache/worker generation isolation.

Migrate existing original-game data and state without moving or deleting it
silently. Preserve custom external storage locations. Legacy Atlas exports may
be treated as original-game formats under an explicit compatibility rule;
ambiguous unlabelled imported caches need provenance checks before assignment.
Keep profile migration reversible and test it with the existing `/Volumes/SSD/data`
configuration. Do not repurpose that directory for Below Zero experiments.

### Small adapters, common engines

A profile adapter supplies world path, active data roots, source types, layer
rules, special overlays, recipe/craft-menu rules, save schemas and feature flags.
Share binary safety limits, Addressables dependency resolution, transforms,
geometry/material readers, atomic activation, search, crafting expansion, icons,
worker handling and UI components.

Detect identity from multiple installation facts and extracted metadata. Folder
names alone are insufficient, and retained shared/obsolete classes are not reliable
game identifiers. Fail clearly on ambiguous or unsupported build layouts. All
fingerprints/cache keys must include game, source dependencies, adapter version
and extraction settings. No cross-game reuse based only on a prefab name/hash-like
bundle suffix. Below Zero has substantially more bundles: continue bounded,
visible-only loading and dependency-based exports rather than loading them all.

## Work by subsystem

| Subsystem | Reuse | Required adaptation |
| --- | --- | --- |
| Setup/import manager | Worker queue, tool bootstrap, cancellation, atomic activation | Detect both installations, select profile, per-game stage requirements/provenance |
| Crafting | Demonstrated TechData/CraftData extractor and Rust calculator | Active menus/unlocks, legacy filtering, Below Zero items/icons and station paths |
| Encyclopedia | Entry UI, search, image/model/material pipeline | Resolve selected GameData/PDAData asset references, current story content and scans |
| World objects | Prefab DB and sampled object-tree decoding | Expansion root, full cell/schema checks, transform/biome mapping and classification |
| Terrain/maps | Raster formats, meshing/rendering machinery | Dynamic layers, ice/land/underwater geometry, correct origin and cave classification |
| Events/progression | Reference UI, trigger graph infrastructure, audio player | Branches, ordering, scan bounties, calls/telepathy, current story version and options |
| Saves | Bounded protobuf decoding and inventory/transform code | Verify every used field/enum, new components, options, snapshot identity and vehicles |
| Base planner | Placement/editor/undo, models, graph/material calculations | Imported Below Zero rules, supported pieces, room power toggles and new fittings |
| Food/garden/renewables | Existing calculations and UI | Re-extract values/behaviors; options, new resources and cold-related consumables |
| Environment/tools | Temperature/resource comparison infrastructure | Cold resistance, shelter/weather scenarios, Below Zero hazards and vehicle rules |
| Sharing/distribution | Packaging/audits and authored runtime tools | Both-game identity checks, helper compatibility, documentation and platform validation |

### 1. Setup, manifests and import stages

`src/setup.rs`, `importer/import_game.py` and `tools/extract_world.py` assume the
original game. `normalize_game` specifically requires
`SNUnmanagedData/Build18/biomeMap.bin`; world extraction fixes that path too.
`importer/data_sections.py`, `src/data_manager.rs` and `src/assets.rs` need a
capability-aware list of sections and required outputs. Current mandatory files
include Aurora, sea-treader paths, lifepod start mask and original cave rasters.

Separate genuinely common required data from game-specific sections. For Below
Zero, do not create empty Aurora files merely to satisfy old validation. Unsupported
sections should be absent and hidden; an import failure must remain distinguishable
from an intentional absence. Additional imports must match the profile fingerprint
and selected dataset, preserving the previous valid cache on failure.

`SchemaProbe` works on this assembly, but default hard-coded reference/event
lists in `import_game.py` need capability checks. Similar or retained type names
do not prove the corresponding gameplay feature belongs in Below Zero's UI.

### 2. World maps, land, ice and caves

Move `LAYER_NAMES`, `cave_layer`, fixed raster lists and numeric layer tests out
of shared logic. Current assumptions span `src/lib.rs`, `src/maps.rs`,
`src/map_screen.rs`, `src/map3d/visibility.rs`, rasterizers and import validation.
Use stable layer IDs and layer descriptors, not six-element arrays or sentinel
indices such as 6/7 for special views.

Derive Below Zero biome groups from its authored data and verify representative
positions. Candidate views include surface/land, underwater regions and distinct
cave groups, with a general height slice. Names and exact grouping need extraction;
original Jellyshroom/Lost River/Lava layer rules must not be reused.

Terrain dimensions match, but that does not establish world origin or surface
interpretation. Extract the terrain/root transform, validate batch transforms,
and handle positive elevation, overhangs, submerged ice, ice ceilings and openings.
Check static meshes/ice separately from voxel terrain so non-voxel obstacles are
not lost. Preserve enough intervals for stacked land/caves and test shorelines,
height/depth labels, cave cutaways and 2D/3D/PNG export consistency.

`TerrainProbe` links the game's firstpass assembly, whose hash differs between
installations. Check API/layout compatibility and actual mesher output with the
Below Zero assembly in a separate helper process. Same version-4 headers and
Unity revision are encouraging, not a completed terrain compatibility test.

Object filters/catalog classification and spawn expectations also need Below
Zero rules: harvest yields, guaranteed placements versus weighted slots, creature
habitats, artifact sites, land resources and authored structures. Retained `_old`,
`_cut` or obsolete assets must not become active map locations unless reachable
from the selected world/story graph. Replace Aurora/Degasi-specific overlays with
Below Zero authored sites and relevant interaction/hazard data.

### 3. Crafting and encyclopedia

Promote the successful recipe smoke check into a real per-profile import. Validate
linked outputs, cycles, duplicate labels, stations, default unlocks, scan routes
and icons. A recipe or TechType existing is not proof of normal obtainability:
for example this extraction flags `SeaTruckPlanterModule` as legacy.

Below Zero `Player.GetGameData` selects `gameDataV1` or `gameDataV2` according to
save story version; `SaveLoadManager` defaults to Reboot/version 2. `GameData`
references the chosen `PDAData` and story subsystem prefab. Follow those PPtrs
and dependency bundles instead of assuming the first `PDAData` dump from
`main.unity` is authoritative. Choose current story data by default; either
support older saves with their dataset explicitly or reject them clearly.

PDAData retains encyclopedia/scanner/defaultTech/analysisTech/compoundTech and
adds precursor scan bounties and calls. Import these, localized display text,
images, creature/property data and new food/plant/resource information from the
same source version. Unknown properties remain unknown rather than borrowing
original-game defaults for a shared TechType name.

### 4. Events, story and audio

Extract typed conditions and trigger edges from `StoryGoal.preconditionGoals`,
`BranchingGoal`, `OrderedGoalData/Tracker`, progression assets and scan bounties.
Branches depend on completed goals; an ordered trigger selects the next incomplete,
unscheduled goal and checks preconditions. These are different relationships and
must remain distinct in the graph. Include player safety/in-base conditions,
muted/cancelled messages and GameOption.Story, not only positive prerequisites.

Discover goals and audio from the selected GameData/story prefab and PDACalls/
PDALog data. Reuse FMOD parsing/playback, but verify Below Zero bank/event paths,
subtitles, conversations and telepathy. Do not import original explosion/rocket/
radio progression as active content simply because classes remain in the assembly.
Maintain spoiler controls across map, encyclopedia, completion and progression.

### 5. Save support

The existing parser hard-codes numbered fields in `tools/read_save.py` and
`tools/save_base_plans.py`. Below Zero retains many Player fields but also adds
calls, suffocation state, story scan counts, muted/cancelled goals, body cold
state, custom options and new vehicles. Compare ProtoMember schemas for every
consumed component; generate versioned schema evidence and maintain tested
adapters rather than assuming matching container format means matching meaning.

Resolve Below Zero equipment, inventories, battery state, base cells/fittings,
room powered state, SeaTruck segment connections/upgrades, Prawn, Snowfox and
Spy Pengling ownership where persisted. Preserve unsupported-component reports.
Read storyVersion and custom GameOptions; a simple Survival/Creative label cannot
represent every rule. Mark all results as last-save snapshots.

No real Below Zero save was validated. The two installation-local SNAppData save
locations checked were absent; this is a bounded search, not proof that no save
exists elsewhere. A representative save is required before this stage can pass.
Wrong-game save handling must be explicit when native metadata is ambiguous;
use verified provenance/schema/build evidence and confirmation of profile rather
than silently trusting a filename or shared numeric ID.

### 6. Base planner, power and saved bases

Re-extract Below Zero builder catalogs, Base enums/tables, ghost/generator models,
sockets, bounds, skin/material bindings, hull strength, placement and power rules.
The planner editor can remain shared. Do not reuse serialized enum ordinals or
Subnautica catalogs just because large rooms and common corridors exist in both.

`BaseControlRoom` allows room power toggles; `Base` has per-cell power consumption
and serialized `unpowered` state. Extend forecasts and saved-base recovery to
model that state and Control Room effects after inspecting their actual rules.
`BaseRechargePlatform` introduces vehicle charging behavior. Validate all current
Below Zero builder pieces/partitions/fittings, with clear unresolved exceptions.
Known original-game planner limits do not count as completed Below Zero support.

SeaTruck segment attachment is a different graph (`SeaTruckSegment` front/rear
connections, motor, relay, weight, crush damage), not a habitat corridor graph.
Keep it in a vehicle model. A vehicle configuration view can share rendering,
materials and recipe calculations without pretending segments are base pieces.

### 7. Cold, weather, vehicles and other tools

Re-extract food/harvest/breeding/scanner/fuel/solar/thermal data. Below Zero uses
GameModeManager options for Hunger, Thirst, Story and other systems; existing
source-pattern readers must be tested against that code. Preserve land elevation
and appropriate solar/environment assumptions in site comparisons.

`BodyTemperature` uses exposed/sheltered curves, resistance, interior/water/ambient
temperatures and saved cold/buff state. `TechData` includes coldResistance.
A cold-planning tool needs those serialized curves, weather profiles, warming
sources and consumable effects. Present chosen-weather scenarios; static map
coordinates cannot promise the future weather or exposure of a moving player.

`SeaTruckUpgrades` has four upgrade slots, strongest depth selection and motor
modifiers; `SeaTruckSegment` supplies connections/weight. `Hoverbike`, Prawn and
SpyPenguin require their own reference/loadout/energy rules. Include the new
vehicles in save inspection and statistics even if a full vehicle assembly editor
is introduced separately. Derive special overlays/interaction information for
Below Zero facilities, artifact scans, Spy Pengling sites and environmental
hazards from active authored instances, not a filename list.

## Implementation sequence and acceptance gates

| Stage | Deliverable | Acceptance gate |
| --- | --- | --- |
| 1 | Game identity, profile storage, safe restart switching and migration | Existing original-game cache/state preserved; wrong-game cache/plan rejected; workers cannot activate into another profile |
| 2 | Profile-aware setup/import graph and recipe/encyclopedia import | Real Below Zero import with correct GameData/PDAData; recipe/unlock/icon consistency; failed import preserves both games |
| 3 | Expansion objects, terrain, dynamic layers and overlays | Real full map import; verified coordinates/land/ice/cave examples; 2D/3D/export agreement; original map unchanged |
| 4 | Story/audio/progression/completion | Typed branch/order/scan-bounty fixtures; selected story dataset; real audio and save-state comparison |
| 5 | Save adapters and saved bases/vehicles | Representative real save with containers, constructed base and vehicles; schema/ownership checks; zero writes to save |
| 6 | Complete builder/power support and shared companion tools | Below Zero catalog coverage report, room power tests, source-derived survival/growing/resource values |
| 7 | Cold/weather and Below Zero-specific reference/hazard content | Imported curves/profiles; explicit scenario assumptions; authored-site and saved-state checks |
| 8 | Release validation/documentation | Clean-machine setup; both games alone and together; signed macOS package; Windows/Linux imports and GUI exercised before claiming those platforms verified |

Build and package to ignored `artefacts/` after each implemented feature; commit
stages locally, and push/publish packages only when requested. This document-only
investigation does not need a rebuild.

Test shared contracts once and add fixtures where behavior differs. Preserve the
current original-game regression suite. Add manifest/identity migration tests,
profile isolation, malformed data/cancellation, legacy exports, options/thresholds,
story branches, SeaTruck ownership, room power and cave/ice geometry. Measure
import time, peak memory, cache size and large-world UI behavior on both games;
more bundles need not imply proportionally more loaded assets.

Full-support sign-off means each existing applicable Atlas feature works on the
selected game, inapplicable original-only features are hidden, and Below Zero's
core differing rules are represented or explicitly bounded. It does not require
recreating the game, predicting live weather, or building a playable vehicle/base
simulator. New optional conveniences can ship later, but data isolation, correct
world/story selection, terrain, saves and builder interpretation are prerequisites.

## Remaining uncertainty

The shared pipelines passed bounded metadata/prefab/recipe/object checks, not an
end-to-end import or native GUI session. Full CellsCache decoding, terrain meshing,
active PDA/story asset references, model/texture breadth, custom-option effects,
audio routing and real-save reconstruction remain to be verified. No defensible
calendar estimate follows from these smoke checks alone; stages 2–3 should
establish that estimate before promising a release date.
