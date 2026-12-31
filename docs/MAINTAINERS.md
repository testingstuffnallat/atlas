# Maintainer guide

This guide describes how Atlas is divided up and the contracts that keep imported game data, personal state, and the map working together. Start with the relevant module before tracing a feature across the whole application. Specific name, field and targeted rules that general logic cannot derive are listed in [TARGETED_RULES.md](TARGETED_RULES.md); a targeted rule that is not listed there should not be in the code.

[ARCHITECTURE.md](ARCHITECTURE.md) covers the structural contracts that cut across features: background jobs and dialogs, persistence, validation and performance caches. This guide covers the feature and data contracts. The two overlap in the application-structure summary below; merging them is a separate decision, not done here, so keep a fact in one place and link to it from the other.

## Documentation map

- [ARCHITECTURE.md](ARCHITECTURE.md) – source layout, background jobs, persistence, performance caches.
- [BASE_BUILDING_RULES.md](BASE_BUILDING_RULES.md) and [BASE_PLACEMENT_RULES.md](BASE_PLACEMENT_RULES.md) – base planner integrity, power and placement evidence and limits.
- [BELOW_ZERO_SUPPORT.md](BELOW_ZERO_SUPPORT.md) – historical Below Zero investigation and design evidence.
- [BIOME_MESH.md](BIOME_MESH.md) – unfinished Biome Mesh behaviour, limits and authored-volume evidence.
- [GUI_CONSISTENCY.md](GUI_CONSISTENCY.md) – shared chrome, layout rules and on-touch conventions.
- [MCP.md](MCP.md) – MCP tools, limits and safety rules.
- [MESH_DEPTH.md](MESH_DEPTH.md) and [MESH_DEPTH_PROTOTYPE.md](MESH_DEPTH_PROTOTYPE.md) – Mesh Depth feature and its prototype CLI.
- [MODEL_RENDERING.md](MODEL_RENDERING.md) – static world model extraction and rendering.
- [RELEASING.md](RELEASING.md) – building, packaging, pushing and publishing releases.
- [SECURITY.md](SECURITY.md) – packaging and dependency controls for downloaded tools.
- [TARGETED_RULES.md](TARGETED_RULES.md) – targeted rules and explicit references general logic cannot derive.
- [TERRAIN_COLOURS.md](TERRAIN_COLOURS.md) – optional terrain material import, appearance and diagnostics.
- [TERRAIN_IMPORT.md](TERRAIN_IMPORT.md) – terrain sources, full-terrain pipeline, validation and reuse.
- [`../importer/README.md`](../importer/README.md) – importer dependencies, command line and dataset behaviour.
- [`../web-map/README.md`](../web-map/README.md) – local web map layout, exclusions and how it runs.

## Application structure

- `src/main.rs` declares modules and selects the entry point. `src/app.rs` (`DistributionApp`) coordinates navigation, imports and preferences and owns each tab. `src/map_screen.rs` (`Atlas`) owns map state and temporary UI state such as the selected objects, map center, zoom, and custom pins; its `interaction` module draws the map panels and handles picking. Structural contracts for jobs, dialogs, persistence and caches are in [ARCHITECTURE.md](ARCHITECTURE.md).
- `src/maps.rs`, `src/overlays.rs`, `src/identifiers.rs`, and `src/filters.rs` provide map geometry and the map's extracted object data. `src/lib.rs` and `src/assets.rs` validate and load the imported map cache. Map data is cached globally for a session; replacing it requires the restart flow in Import Data.
- `src/encyclopedia.rs`, `src/crafting.rs`, `src/events.rs`, and `src/saves.rs` each own one non-map screen. Keep screen-specific selection and search state inside that screen. Shared save state is passed as an `Arc<serde_json::Value>` snapshot; screens must not independently reread the save folder.
- `src/crafting_model.rs` builds the recipe graph and material plan. It is intentionally separate from egui rendering so recipe expansion, quantity arithmetic, and checklist completion can be reasoned about independently.
- `src/audio.rs` reads only the locally imported audio index and files. It guards media paths before opening files and owns playback state.
- `src/data_manager.rs` presents import/delete actions. `importer/registry.json` is the one authored registry of sections, scripts, intermediates, checkboxes and Basic presets; Rust embeds it and the Python orchestrator reads it.
- `src/setup.rs` starts imports and locates app resources and the local Python runtime. Import the user's game into the application data directory; do not treat a working-tree fixture as an installed cache.
- `importer/import_game.py` coordinates extraction, validation, and publication. Its extractors under `tools/` read local game files and write generated datasets. Publication is staged so a failed import does not replace the last valid data.
- `distribution/package_release.py` bundles the application and authored tools, then audits the package for game assets. `distribution/tests/` tests the packaging rules.

### SchemaProbe structure

`importer/SchemaProbe/Program.cs` is one top-level-statements file holding
every mode: `--scene-transforms`, `--console-commands`, `--decompile-types`,
`--decompile-type`, the AssetStudio reflection modes (`--asset-references`,
`--model-render-state`, `--model-physics-state`, `--model-skin-state`), and
the fallthrough evidence mode. Top-level locals share one declaration space
across all of them, so a mode block redeclaring a fallthrough local is CS0136;
`importer/tests/test_schemaprobe_source.py` scans for that collision class
because the Python tests have no .NET SDK. Splitting the modes into separate
files or classes is a worthwhile refactor, but it is deferred as isolated
work: it touches every mode at once, changes the helper source stamp, and
needs a republish plus a real import per mode to prove nothing moved. Do not
fold it into an unrelated batch.

## Save reader

The save feature has two layers:

1. `tools/read_save.py` reads the game slot's `gameinfo.json`, `scene-objects.bin`, and `global-objects.bin`. It parses only the protobuf fields whose schemas were confirmed from the game's managed code. Unknown components are skipped as length-delimited records; their data is not guessed or executed.
2. `src/saves.rs` launches that reader on a worker thread, receives a JSON snapshot, and renders it. The reader source is embedded into the binary with `include_str!`, so the user does not need a separate script file. `DistributionApp::update` polls the worker and shares the last successful snapshot with the encyclopedia and event screens.

The binary format uses protobuf wire types and length-prefixed object records. Keep parsing bounded: the reader limits input sizes, field counts, component counts, and object counts. It checks the selected save's supported format versions and rechecks file metadata and hashes after reading. A refresh failure leaves the last successful in-memory snapshot available and reports the error. Never write to a save folder or include a real save in a test fixture, release, or source archive.

The snapshot currently covers player condition and position, lifepod position, encyclopedia and PDA records, saved technology additions, scanner progress, story goals, and queued/scheduled radio messages. Saved world time is used only to compare scheduled goal time to the clock captured in that same snapshot. Cached cells are not evidence that a player visited a location. Default blueprints are not stored in the player's `known_tech` list, so that list is explicitly presented as additional saved unlocks. Player inventory and equipment, cached/scene storage, vehicles, constructed objects and possible slots are decoded where their saved identifiers and relationships are available. `inventory_status` distinguishes available, partial and unknown contents.

When extending save coverage, first confirm the field definitions and serialization path in the matching game assembly. Add a small parser function for the specific message, document how the resulting state should be interpreted, and keep the output JSON stable unless the Rust consumer is updated in the same change. Avoid interpreting an absent field as a negative game fact: it may simply not be serialized.

## Imported data and personal state

Imported game-derived files live under each game's `data/` folder inside the chosen Atlas root (the platform default folder, or the custom folder named by the pointer file; see `src/storage.rs`). Personal settings and crafting selections live alongside that directory, not inside an imported dataset. The Import Data manager removes or replaces only files owned by the selected catalog section. If a new generated file is added, update all of these places:

1. the relevant extractor and its validation;
2. `importer/registry.json` section/script ownership;
3. the single-purpose script in `importer/scripts/` and its stage in `importer/lib/stages.py`;
4. release audit exclusions in `distribution/package_release.py` if the file contains game-derived data;
5. documentation for the import/delete behavior.

Keep game-derived content out of GitHub. The packager's audit is a final guard, not a substitute for checking what an extractor writes.

## GUI consistency

Shared chrome tokens, components, scrolling and responsive rules,
plus the split/rename/expand-on-touch conventions, are in
`docs/GUI_CONSISTENCY.md`.

## Making changes safely

Trace a user action from its screen into the model or importer, then check the state owner and data lifecycle before editing. Prefer adding a small named helper when parsing, validation, coordinate conversion, or ownership rules need explanation. Comment on why a rule exists or what evidence supports it; avoid comments that only repeat the next line of code. Keep the map independent of other tabs so the app can start when no map dataset is installed.

The root `README.md` documents build, import, and packaging workflows. `importer/README.md` documents extraction setup. For details of a binary extractor, document its input, output, coordinate convention, and failure conditions next to that tool.

## Saved world contracts

`read_save.py` parses serial and legacy cell data as single object trees. Waiter data is a sequence of trees without an outer length prefix, as written by `EntityCell.SerializeWaiterDataAsync`. Do not feed the full waiter buffer to the single-tree parser. `forest()` checks every tree; malformed groups increment coverage counters with bounded warning examples.

Resolve coordinates by applying local TRS transformations from the object through every ancestor. A missing parent, cycle, excessive depth or non-finite result means the position is unresolved, not a root at local coordinates. Inventory ownership does not depend on the position resolving: collect all objects first, then walk pickupable parent chains to containers/vehicles. Stored items are not plotted as separate world objects.

`category` identifies where a marker came from; `object_kind` identifies semantic controls such as Storage or Vehicle. For a cached marker both its loaded-type checkbox and semantic category control must allow it. Snapshot indexes/layers/colors are rebuilt on snapshot replacement. Name-format changes invalidate presentation caches too; ordinary UI frames must not scan the prefab catalog per saved object.

Coverage and inventory status must be preserved when changing extraction or UI code. Zero contents with unknown status is not proof of an empty container. Save reads bound both ZIP and inner CMP/zlib expansion, then recheck the input file set, metadata and hashes before returning a snapshot. Python workers never write game files. Component payloads may contain legitimate non-finite timers; those values are accepted in component data and sanitized before entering the snapshot, while non-finite transform positions remain unresolved and truncated numeric fields still skip the record. `coverage.cells_cache_missing_batch_columns` lists only interior X batch-column gaps between `CellsCache` archives present in the save, because columns outside that span may be legitimate edge or void columns the game never serialized; Save Details uses it to explain blank bands in the loaded-object map without marking the read partial.

Condition checks in `saves.rs` recognize the exact predicate wording emitted by our event extractor. Unknown text is never treated as a failed predicate. If the extractor changes that wording or adds a structured predicate format, update evaluation and regression tests together.


## Reference and world-feature extraction

`extract_encyclopedia_prefabs.py` joins `EntTechData` to `prefabs.db`, resolves typed components or native prefab roots when generated TechTags are unreadable, and retains gameplay component defaults. Its shared `build_model` helper resolves renderer mesh pointers in serialized-file scope for the base-planner, Aurora and structure model extractors; encyclopedia entries carry no model previews. Static models use `ATLAS3D1`. Unresolved pointers are not joined by coincidental path IDs. Parsed prefab checkpoints are tied to tool source and input bundle identities.

`extract_encyclopedia_details.py` joins these records to PDA entries, scanner tables, default/analysis/compound technology unlocks, recipes, story effects and literal encyclopedia grants discovered by Cecil. Defaults are distinct from runtime rules; Warper melee uses its evaluated attack curve, while spawner settings remain separately labelled. Base integrity uses named cell/face tables and the game's depth expression, not a fabricated universal per-part total. Encyclopedia reference data contains statistics and acquisition rules; model viewing and model imports are no longer part of Encyclopedia.

`extract_world_features.py` places prefab-local arch and collider geometry through serialized world-instance transforms. `PrecursorTeleporter.warpToPos` is the direct destination. Destination-only markers do not imply a reverse link. Brine bounds distinguish acid triggers from non-acidic atmosphere volumes. Precursor Arch Links and Brine Pools are separate Unfinished imports (`alien-arch-links.json`, Subnautica-only `brine-pools.json`), default off and excluded from ordinary Map completeness; legacy `world-features.json` is recognised and materialised into the split files.

The 3D viewer filters its element buffer on layer changes. The surface keeps its full submerged shell, while enclosed cave floor/ceiling intervals determine cave membership; a 12-metre tolerance accommodates the 8-metre optimized viewing mesh. Vertical range and manual cuts are shader constraints. Borders never substitute sea level for missing terrain heights. `ModelPreview` shares the renderer while owning a separate camera and GPU resources. Reference extraction tests use synthetic data; real game fixtures stay outside this repository.


### Shared model/texture import batches

`tools/model_bundle_cache.py` partitions Addressables bundles into deterministic
batches (24 files / 32 MiB compressed, two workers). Info exports select hierarchy,
material and gameplay PathIDs before dumping; mesh and texture byte-array dumps
are avoided. Virtual indexes retain serialized-source identity alongside PathIDs.
The model builder preserves OBJ winding/UV handling and produces the same geometry
as the per-prefab path. `model_bundle_cache.VERSION` and the explicit prefab-format token
must be bumped when an incompatible output format changes; comment-only edits do
not invalidate completed imports. Batches checkpoint only after all exports and
external-reference tables succeed. Partial model resumes retain the original batch
partition to reuse completed batches.

Texture imports collect bindings first (one batched recovery for legacy models),
then export only required Texture2D IDs across the union of dependencies. Texture
lookups prefer the serialized source and reject ambiguous numeric IDs. Independent
texture refreshes never write imported model binaries.

Addon activation links unchanged files into its staging directory and copies the
manifest. Every replaced owned path must be unlinked before writing. Never edit an
unchanged linked file in place. Manifest hashes are reused only for unchanged source
inodes, and validation reads only the datasets affected by the addon. This avoids
copying and revalidating terrain when replacing encyclopedia media.

Successful imports retain reusable model/texture batches and parsed model outputs under `data.import-work`; other work is removed unless `--keep-work` is set. Statistics and model checkpoints have separate directories so refreshing statistics does not invalidate model checkpoints. Source fingerprints still invalidate caches on game changes.

### Terrain reuse and concurrency

The terrain stage owns its bounded local result cache. Restore verifies
all files before copying them into the private build directory; never hard-link
mutable build outputs back to this cache. `cleanup_import_work` preserves the
cache after successful imports. Update its key/version when changing terrain
semantics or new input dependencies. Failed cache writes are optional failures.

Full mesher workers run in separate processes because the selected game's mesher
can use static state. Strided source partitions are consumed in round-robin order
to recover the original sorted sequence. Each worker waits for an acknowledgement,
which bounds temporary geometry and permits safe cancellation. Native processors
share `tools/terrain_mesh_io.h` for bounded binary reads and OBJ numeric parsing.

## Base planning

Base floorplans are composed in `src/base_floorplan.rs` from per-piece top-down silhouettes and connection ports imported into `builder-catalogue.json` by `tools/extract_base_planner.py`. Interior shapes stay behind Show Interior, unknown pieces show a marker, and a Base Planning reimport is needed after the footprint format changes. Overall shows every level faint-to-strong; the level slider then isolates one level while vertical connectors stay marked on both connected levels. Saved Bases, Base Sharing, the optional floating Base Planner preview and loaded-save map floor plans share the composer. Plans also carry `free_placements` for independent constructables at exact local position/quaternion; the save reader reconstructs them from saved parent transforms rather than snapping them to grid cells or face slots. Vehicle/Lifepod footprints, ping metadata and PDA icons are imported by the `save-floorplans` and `pda-signal-icons` sections into `save-floorplans.json`, `ping-icons.json` and `ping-icons/`.

`src/base_planner.rs` owns the Base Planning tab and the user plan (`planner-workspace.json` in the per-game state folder inside the chosen Atlas root; a legacy `base-plan.json` beside the saved-plan library is still listed, never rewritten automatically). `src/base_planner_rules.rs` keeps grid, socket, face and interior-slot validation separate from rendering. `src/base_planner_collision.rs` evaluates imported query volumes against physical colliders and supplies mounting-surface raycasts. `src/base_planner_energy.rs` calculates integrity and operating estimates from imported rule data. `src/map3d/planner.rs` reuses the map camera and mesh decoder while owning an isolated water-blue viewport with shared material/texture caching, opaque and sorted transparent passes, and optional white-model display.

`tools/extract_base_planner.py` assembles the actual Habitat Builder catalog and model parts from the selected game. `tools/base_planner_physics.py` imports version-checked colliders and assembles convex hulls without using render bounds as physical volumes. `tools/base_planner_rules.py` extracts numeric rules from local code evidence and serialized fields. The independent `base-planner` section owns `base-planner.json` and `base-planner-models/`; it neither requires nor replaces map/encyclopedia datasets. Keep generated files and decompiled evidence out of source control. The packager rejects both planner data and model folders. The finding ledgers in BASE_BUILDING_RULES.md and BASE_PLACEMENT_RULES.md distinguish observed static rules, planning assumptions, and remaining limitations.

Base planner geometry assemblies preserve per-index material bindings through `tools/base_planner_textures.py`; PNGs are deduplicated under the planner model section. The planner-specific surface filter excludes fog/flood/water masking meshes and chooses serialized underwater `BaseSurfaceModel` branches. `mesh_parts.connection_mesh` replaces a closed wall at a live socket. Stacked rooms omit only exterior roof/bottom shells, retaining interior ceilings/floors. Attachment `mesh_variants` resolve owner-specific faces. Keep these metadata paths covered by importer validation and scene-selection regressions.

Planner glass uses tint-opacity alpha blending as an explicit preview of the game's custom reflection/refraction shaders: panes are two-sided, their albedo texture is not sampled (room panes share the interior atlas), and preview opacity is capped. Preserve source policies in imported descriptors; never infer transparency from opaque frame texture alpha (smoothness). The glass toggle must not disable decal cutouts or non-glass blend passes. Imported per-material CullMode is applied to non-glass materials with clockwise front faces because the shared Unity-world camera reflects projection handedness. A fitted glass dome suppresses the room ceiling-cover squares as well as the exterior roof and interior ceiling, matching Base.BuildRoomGeometry/BuildLargeRoomGeometry skipping Solid Above faces; stacked rooms keep their covers. Ordered Removal (default on, persisted) keeps the game attached-first removal requirement; off cascades recursively to fitted attachments, joining bulkheads, spanning ladders and placements above a removed foundation, as one undo step. Optional native GL fixture tests render both authored surfaces and locally imported window scenes without bundling fixture assets.

Optimized moonpool skins are baked by `tools/base_planner_skin.py` using SchemaProbe's additive `--model-skin-state` export. Bone hashes resolve against the selected Avatar's default skeleton, inverse bind poses and weights; the Animator transform is applied once. Do not replace this with renderer offsets or delete the mechanism/antenna meshes. This is a static default pose, not animation playback. Room floor/ceiling plug parts retain local cell metadata; `cover_is_open` removes only the plugs actually used by ladders/containment. Partition rendering groups all half-faces per cell and selects the imported `Base.GetPartition` junction, with a separate doorway/door model.

### Base planner hierarchy and selection

The persisted plan separates the interior context (`selected`) from the removal
selection (`selected_ids`). Selecting a room or base expands the latter to its
children; selecting an attachment retains the room only as interior context.
Keep these separate to avoid deleting the parent when removing interior items.
`base_groups` joins room connections and explicit base identities so exterior
equipment stays with its base. User names are stored by base identity.

Unsupported partitions are retained in `disabled_partitions`, excluded from
rendering and calculations, and removed when their parent is removed. Every
load path (saved plan, shared plan, paste, workspace) suspends them through
the same helper and surfaces a visible count notice; MCP edits containing
partitions are rejected instead of silently suspending them. The
charging master switch updates existing chargers and applies to newly placed
chargers. Room support assemblies and foundation-specific bottoms are separate
imported mesh parts; dome attachments suppress the normal ceiling parts.

### Base-plan saves and edit history

`base_planner_saves.rs` owns the `base-plans` library beside the working
`base-plan.json`. The versioned `atlas-base-plan` envelope holds only user plan
records; old raw plans remain loadable. ID/parent checks reject malformed files.
A saved base is a subset including its attachments. Merges remap object and base
IDs and shift the incoming footprint onto a free column of the planning grid.
Replacement first writes a recoverable library snapshot. Files with duplicate
names receive suffixes rather than overwriting previous saves. The included
benchmark is synthetic authored placement data, with no game assets.

`base_planner_edit.rs` holds 100 undo/redo snapshots. The UI records one content
change per frame; selection changes do not clear redo. Native text fields keep
their editing shortcuts. Clipboard records include room contents and can also
represent individual interior pieces, which require a compatible target room.
Pastes validate interior occupancy and roll back the full operation on failure.

Corridor import reads `Base.RegisterCorridors` for each shape's authored solid
faces. The shell alone lacks replaceable side panels and floor/ceiling inserts;
`BuildCorridorGeometry` also requires interior cover counterparts and supports.
These are imported as separate parts, while caps remain removable at connected
faces. T-compartment connection directions must follow the authored cap faces.

Vertical corridor sockets are exposed on solid I/T/X compartments at half the
cell height in both directions, including normalization of older imports. Their
ceiling/floor inserts open when a vertical tube attaches. Grid snapping preserves
the requested vertical layer so nearby side sockets cannot drag a stacked piece
back into an occupied room. Pointer placement uses physical ceiling/floor hits
to target the adjacent layer. Support assemblies are hidden in the planner,
including the fallback preview assembled by new imports.

### Planner performance

`Planner::derived` caches scene instances, base groups and the power/hull summary
against the current plan records. All plan mutations (including selection color,
undo, loads, charging and depth changes) are detected by the key comparison;
`reload` explicitly clears cached values when imported metadata changes. Camera
movement does not rebuild scene topology. Keep the uncached `build_instances`
path deterministic and avoid including camera state in this cache key.

Opening queries receive only ladder/containment records instead of repeatedly
scanning every furniture attachment. GPU draw preparation conservatively rejects
transformed model bounds entirely outside the camera frustum, retaining objects
that intersect the view or contain the camera. Geometry bounds come from the
loaded mesh, not the room-wide picking box.

`--atlas-base-benchmark DATA PLAN OUTPUT` measures release-build CPU scene
preparation and egui side-panel layout using an isolated workspace. It reports
seven measured frames after a warmup for several plan sizes. This is not a GPU
or model-loading benchmark and must not be described as an FPS measurement.

Vertical corridor openings require both the exterior and interior authored
opened-cover meshes. Removing the entire closed square loses the surrounding
frame. `opened_mesh` is a validated import reference alongside other mesh parts.

### Vehicle Bay placement-mask identity

`ConstructorInput.validCraftPositionMap` is the authoritative serialized texture
reference. The constructor display artwork has the same 512px dimensions and
must never become `mvb-placement-mask.bin`. The importer exports the mask into
its own `mvb-mask` directory, separate from MonoBehaviours and display textures.
`vehicle_bay_mask.read_mask` resolves the texture PathID through `assets.xml`
and rejects coloured display imagery, allowing RGB565/BC1 neutral-colour
quantization. Native green > 0.5 sampling and north-first exported rows remain
unchanged. Reimport only **Map → Vehicle Bay Placement** to repair an old mask;
terrain and other imported data do not need to be replaced.


## Planning tools

`tools/extract_planning.py` reads the selected installation's scanner tables, unlock prerequisites, fuel tables, temperature curves and day/night timings. Its output is partitioned at publish into private Blueprints, Scanner, Temperature, Fuel and Power, and Commands imports, never shipped resources. Generation is shared; ownership, status and deletion are per split file. Legacy `planning.json` is recognised. Missing serialized fields remain unknown.

`src/planning.rs` owns blueprint/fuel tools, cached 2D temperature and Scanner Room coverage overlays, and the day/night power integrator. Scanner coverage uses the existing candidate/slot compatibility predicate and full XYZ distance; it does not claim runtime ResourceTracker visibility. Temperature uses imported biome baselines and Hermite curves, excluding local heat targets and Perlin noise. Solar forecasting deliberately declares its smooth daylight approximation. Disconnected planner bases are simulated independently using cached steady-state totals.

Save decoding emits a unique pickupable `inventory_items` ledger with nearest-container ownership. Crafting allocates that ledger once across the recipe graph, consuming owned intermediate products before ingredients and reusing batch surplus. Equipment, queued items, loose world loot and unopened capsules are excluded. The ledger is read-only and old snapshots require a refresh. No planning tools modify saves.


## Companion planning workspace

`src/companion.rs` owns the Tools sidebar and user-owned session state. Its views under `src/companion/` share the same cards, secondary text, status colours and native disclosure headers. `companion_data.rs` lazily refreshes small reference tables by path and modification time; missing numerical fields stay `None`. Food input is virtualized and icons are cached. Site comparisons clone a bounded spatial snapshot onto a worker and discard results if the requested sites changed meanwhile.

`tools/extract_field_guide.py` derives nutrition, spoilage, growth, fruit-return intervals and breeding conditions from imported prefab components and the selected game code. Food/Water, Garden and Resource Renewal are separate imports partitioned from shared field-guide generation; they prepare missing Encyclopedia Statistics prefab input and publish only the selected derived tables. Legacy `field-guide.json` is recognised. It does not assume missing respawn rules prove that resources are finite, or infer seed/fruit relationships from spelling. `plantTechType` can establish a seed-to-mature-plant route, but does not establish harvested quantities.

`tools/save_base_plans.py` decodes the ordered Base cell, face, link, mask and glass arrays. Packed repeated values must retain their order and duplicates, and repeated link/mask byte chunks count in order the same way; `read_save.numbers()` is only for sets of technology IDs. Grid origins, occupied cells, corridor connections and rotated multi-cell rooms use the confirmed saved schema. The declared grid shape is authoritative if an array retains trailing capacity: only its prefix is decoded, the remainder is counted in bounded chunks without expanding or copying it, and one trailing policy applies at every size. Discarded entries proven non-empty are reported rather than silently imported, multi-byte encodings of an empty value still count as empty, and discarded data that is incomplete or invalid, or beyond the per-array classification scan budget, is reported as entries Atlas could not tell were empty rather than guessed either way; malformed data inside the declared prefix still rejects that base. Unsupported positions/furniture are reported rather than guessed. The helper is embedded before the read-only save reader and sent over stdin, avoiding Windows command-length limits. The example save contains no player Base records; synthetic grid fixtures cover conversion instead.

`companion_model.rs` defines version 1 of the single-file `atlas-plan` format (`.atlasplan`). New exports contain only base designs. Legacy crafting, food, marker and site sections are accepted for compatibility but discarded before preview/apply. Imports are size/count bounded, reject unknown envelope fields and validate matching base pieces before applying. Food/Water and Garden are separate pages with independent duration settings. Base loading uses existing merge/ID remapping and undo history. Reading a file is a preview, never an automatic apply/save. `src/dialogs.rs` performs file picking on a worker (`dialogs::spawn`); typed paths remain available without desktop dialog dependencies.

Progression keeps prerequisite groups and alternative trigger routes distinct. A queued radio message is not treated as played. Completion checkmarks are scoped to the selected save and remain separate from recorded progress. The diagram review harness is compiled only in debug builds with the `game-data-tests` feature and an explicit `ATLAS_REVIEW_STATE` path; it is excluded from release builds.

### Planning estimates and food links

`atlas_core::expected_candidates` mirrors `CSVEntitySpawner.GetPrefabForSlot`:
compatible prefab weights are divided by slot density, and totals above one are
normalized together. Keep all competitors in the denominator, including types
that are not displayed. Multiply the selection probability by the authored spawn
count. These are fresh-world estimates, not claims about a loaded save's remaining
resources. Keep fractional expectations until display; only final totals round down.

`resource_estimates` resolves existing tech-info drop parameters through the game's
localized item table. Outcrop chance tests are ordered, with fallback only when no
roll succeeds. Whole-deposit estimates use the midpoint of a recovered whole-yield
range; unavailable ranges remain unknown. Deposit and loose-item localized names
can be identical: never choose the first matching label.

The food guide's optional `map_tech` joins TechData harvest outputs and serialized
Plantable targets to world metadata. Do not infer plant identities from names.
Crafting icons now retain the whole Items atlas, including uncooked food and seeds.
Old installs can reimport Item Icons, Food/Water, and Events independently.
Meal estimates evaluate spoilage at evenly spaced consumption times through the
trip; the chosen food age is its age at departure. They describe one player.

Progression routes are OR alternatives whose required keys are AND prerequisites.
Radio availability differs from radio playback. `OnPlay...` links may navigate to
its radio entry, but completion checks must retain the exact playback key. Missing
scene/animation triggers must not be invented from numbered event names.
