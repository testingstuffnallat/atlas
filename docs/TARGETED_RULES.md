# Targeted rules and explicit references

Atlas prefers general import logic derived from the game files. A few
places need a specific name, field or bundle rule because the general
data does not carry the answer. Each one is listed here with where it
is used, why it exists, the evidence for it, and how it could be
removed. If a rule is not in this document, it should not be in the
code.

## Empty PDA placeholder name tokens

- Where: `tools/extract_events.py`, `tools/below_zero_reference.py`
  (`PLACEHOLDER_KEY`).
- Rule: an empty PDA catalogue entry whose key contains `test`,
  `deprecated`, `unused` or `obsolete` as a delimited token (bounded
  by the start of the key or `_`/`-`, and followed by `_`, `-`, a
  digit or the end of the key) is held back. `Call_Test1` counts;
  `Contest_Log` and `Testament_Log` do not. Entries with message text
  are never held back by this rule. It is published only when story
  data in the import references it, with `placeholder` kept as
  internal metadata only: no "(Placeholder)" title suffix, no
  Unused/placeholder tag, no Show Only Unused filter in Events
  (every event shows by default), and no separate Completion
  bucket (a placeholder radio entry counts in the normal Radio
  bucket). Its message stays empty; Events shows a "No message."
  empty state rather than an invented sentence posing as the
  event's message. Unreferenced ones stay hidden. Older imports
  are not normalised at runtime: stored categories and messages
  display as imported until Events (and Event Audio, for its
  records) is reimported.
- Why: the catalogue alone cannot tell a reachable empty entry from a
  leftover placeholder, and showing every empty test entry as a real
  event is misleading.
- Evidence: Subnautica audit, 22 December 2026. `Test_Radio2` to
  `Test_Radio4` are catalogue-only with no assembly literals, while
  `Test_Radio1` is referenced by a teleporter terminal (below). The
  Below Zero audit export checked 23 December 2026 likewise showed
  `Call_Test1`, `Call_Test1_Dialogue` and `Call_Test1_VoiceMail` as
  PDA-catalogue-only with no assembly literals; they were absent from
  the imported Below Zero events checked the same day, so the token
  rule is a guard for catalogues that do surface them, not a claim
  they were visible.
- Remove by: deriving reachability for every catalogue entry from
  serialized references and code, then publishing by evidence alone
  with no name rule.

## Event dialogue used as a title

- Where: `tools/extract_events.py`, `tools/below_zero_reference.py`
  (`_concise_event_title`), `src/format.rs`
  (`event_display_title`).
- Rule: a localized event title candidate is accepted only when it
  is one short line (at most 96 characters and 14 words) and does
  not repeat the event message. Otherwise Atlas derives the title
  from the goal key, for example `Call_Alan_PrecursorArtifact_found3`
  becomes "Call Alan Precursor Artifact found3". The runtime applies
  the same rule to older imports, so no reimport is needed for the
  list, hover or detail heading to become concise. The full dialogue
  remains in the message and remains searchable.
- Why: some Below Zero `Log_<goal>` localization values contain the
  full call transcript rather than a heading. Using that value as
  the title made giant list rows and duplicated the dialogue in the
  heading, hover and message.
- Evidence: Below Zero Events screenshot, 23 December 2026, with
  `Call_Alan_PrecursorArtifact_found3` showing the whole Alan call
  as its title beside concise `found2` and `found4` entries.
- Remove by: importing an authored short title for every event from
  the game data, if one is ever found, instead of inferring from
  localization shape.

## Targeted story prefab scan

- Where: `importer/import_game.py`
  (`targeted_story_prefab_bundles`, `MAIN_SCENE_DUMP_FILTER`),
  scanned by both event extractors from the `prefab-scan` dump
  folder and the shared main-scene dump.
- Rule: during the Events import, prefab bundles whose stem contains
  `terminal`, `teleporter`, `story`, `goal`, `pda`, `databox` or
  `download` are dumped so serialized StoryGoal trigger references
  inside them can publish referenced placeholders and authored
  routes. The scan is capped at 512 bundles and fails loudly over
  the cap rather than scanning a subset. Results go through the
  asset export cache, so repeat imports reuse them. The shared
  main-scene dump additionally names the scene component types
  that carry serialized StoryGoal fields (`StoryHandTarget`,
  `BlueprintHandTarget`, `PrecursorDisableGunTerminal`,
  `PrecursorTeleporterActivationTerminal`, `Incubator`,
  `EscapePod`, `LaunchRocket`, `TimeCapsuleHandScanner`,
  `CuteFish`, `SeaEmperor`, `EnzymeBall`, `LeakingRadiation`,
  `AuroraWarnings`, `PrecursorGunCentralColumn`), because authored
  terminals and PDA pickups placed in the scene override their
  goal key per instance and the prefab bundle alone does not carry
  that route. Substring matching means `SeaEmperor` also selects
  its babies spawner and `Incubator` its activation terminal.
- Why: the main Events dump does not include prefab bundles, and
  dumping all several thousand bundles does not belong in a cold
  import. Terminal and teleporter prefabs are where serialized
  story-goal triggers on usable objects live, and scene instances
  are where per-instance goal keys live.
- Evidence: `precursorterminalwithteleporter` carries
  `PrecursorTeleporterActivationTerminal.onUseGoal` naming
  `Test_Radio1`, found by the full audit dump. Imported data
  checked 26 December 2026 had 38 encyclopedia entries with no
  recovered acquisition route, most of them authored terminal or
  data-download entries whose trigger is a scene instance the
  prefab scan cannot see; whether the main-scene component dump
  recovers each of them needs a reimport to confirm, since the
  interiors could live in a scene bundle other than the main one.
- Remove by: a catalog that maps prefabs and scene objects to
  their component types, so bundles and scenes containing
  StoryGoal-field components can be selected by type instead of
  by stem or type name.

## StoryGoal field direction by name

- Where: `tools/extract_events.py`
  (`LISTENER_FIELD_PREFIXES`, `LISTENER_FIELD_OVERRIDES`), the
  listener prefixes in the Below Zero extractor, and the standalone
  event reachability audit research script (kept outside the
  repository, in the atlas-research folder).
- Rule: serialized dumps do not carry the code that consumes a field,
  so direction is inferred from the field name. Listener prefixes are
  `disableOn`, `branchOn`, `listenFor` and `prerequisite`;
  `triggerIfTrue`/`triggerIfFalse` branch outcomes are triggers.
  `onUseGoal` and parents ending in `Goal` are triggers. Named
  trigger parents that do not end in `Goal` are `gunDeactivate`,
  `disableGun`, `sunbeamCancel`, `sunbeamDestroyEventInRange`,
  `sunbeamDestroyEventOutOfRange` and `auroraWarning` plus a number.
  Anything else stays unclassified in the standalone audit script and is not
  published as a route by the extractor. Three component fields
  override the name rule because their code only observes the
  goal: `PrecursorDisableGunTerminal.onPlayerCuredGoal` and
  `.gunDeactivate`, and `PrecursorGunCentralColumn.disableGun`.
  Custom-goal string fields (`customGoal`, `customGoalText`,
  `enterCustomGoalText`, `customGoalOnEnter`) are not story-goal
  triggers at all: they complete tutorial goals through
  `GoalManager`, a separate system, and never add a PDA, radio or
  encyclopedia entry, so the Subnautica extractor ignores them and
  the standalone audit script leaves them unclassified. Whether Below Zero
  custom-goal fields behave the same is unproven (no Below Zero
  assembly available).
- Why: counting a listener such as `disableOnGoal` as a trigger
  makes orphan goals look reachable, and counting a tutorial
  custom goal as a story trigger invents a PDA route.
- Evidence: `Goal_Disable_Gun` has 83 `disableOnGoal` listeners and
  real triggers on the disable-gun terminal and handler; the audit
  must reach its verdict through the triggers. The Below Zero audit
  export checked 23 December 2026 had complete bundle coverage and
  showed `triggerIfTrue`/`triggerIfFalse` outcomes, `Ordered*`
  `data.key` entries, `triggerOn*` and `storyGoalOnOpen` being
  reported as listener or unclassified even though the Below Zero
  extractor schedules branching and ordered entries from those
  fields. Decompiled Subnautica checked 26 December 2026:
  `PrecursorDisableGunTerminal` only compares
  `onPlayerCuredGoal.key` in `NotifyGoalComplete` and checks
  `gunDeactivate.key` with `IsGoalComplete` (the handler triggers
  it), `PrecursorGunCentralColumn` only compares `disableGun.key`,
  while `EnzymeBall.onPlayerCuredGoal` both listens and triggers,
  which is why the override is per component. `GoalManager`
  completes `GoalType.Custom` tutorial goals from custom-goal
  strings, separate from `Story.GoalType`.
- Remove by: decompiling every component type with a StoryGoal field
  and classifying by whether its code schedules or observes the goal.

## OnPlay playback goals

- Where: `tools/extract_events.py`, `src/companion/timeline.rs`,
  `src/events.rs`.
- Rule: a goal key starting with `OnPlay` is the playback-completion
  goal for the radio message named by the rest of the key.
- Why: playback completion is scheduled by code, so these goals can
  appear referenced with no serialized trigger.
- Evidence: decompiled `StoryGoalManager` completes
  `"OnPlay" + entryData.key` when a message finishes playing; the
  extractor checks for that expression before relying on it.
- Remove by: reading the playback completion call directly for every
  radio entry instead of matching the key pattern.

## Encyclopedia resource reachability

- Where: `src/reachability.rs`, `src/encyclopedia.rs`
  (`entry_is_unused`, `resource_components`).
- Rule: a scanner-only PDA entry is treated as unused only when every
  scan target has `ResourceTracker` plus `Pickupable` or
  `BreakableResource` prefab components, and the already-imported graph
  has no route to any target: no fixed placement or spawn candidate in
  `metadata.json`, no resolved world TechType in
  `entity-identifiers.json`, no current crafting output or ingredient
  use in `recipes.json`, no field-guide source in `field-guide.json`,
  and no blueprint or fragment route in `planning.json` or
  `tech-info.json`. Legacy crafting use does not count as a current
  route, but a legacy recipe flag does not override positive route
  evidence either: Below Zero cooked and cured fish have field-guide
  food records and ingredient transformations, so an older import
  marking their recipes legacy must not label them unused. Recipe
  categories are read from explicit TechType/TechCategory pairs in
  decompiled CraftData, not one entry per line, because that shape
  varies between games and decompiler versions. An event blueprint
  route with mode 0 (Locked) only reveals the blueprint as locked
  at zero progress and does not count as an unlock route; a legacy
  event route without a mode
  is unknown and does not count either. Crafting rows use the same
  graph (`recipe_is_unused`, `src/crafting/cache.rs`): a crafted row
  with no route besides its own recipe existing – no current
  ingredient use, field-guide source or reachable blueprint
  route – is unused. Menu membership is read from the scheme
  methods the decompiled CraftTree type's Initialize actually
  instantiates (a scheme nothing instantiates is dead code) into
  `menus` and nested `menu_paths` in `recipes.json`, but listing
  alone is not a route:
  the game only offers a menu node once its blueprint is known,
  and a cut upgrade can stay listed in a station scheme after its
  Data Box route is removed. Data Box unlocks count through their
  location route in planning data; planning extracted without
  overlay databox context records `databox_sites_present: false`
  and counts as incomplete evidence, so missing Data Box data
  hides nothing. World placement alone does
  not rescue a crafted row: the finished object still existing as
  wreck decoration does not prove the recipe is offered, though
  placement remains a route for raw rows. A blueprint route counts
  only when its target is reachable: a scan or analysis target must
  be placed or a spawn candidate, field-guide sourced, used by a
  current recipe, or itself have a reachable blueprint, because cut
  content keeps its fragment scan record after the fragment stops
  being placed. Two authored records also prove a scan target is
  current, since authored interior objects and many fragments have
  no world-entity record: a scan route naming an encyclopedia
  entry, and a scan route for the TechType itself. An imported
  databox location route is placement evidence, and compound
  routes need every prerequisite reachable. Constructor recipes
  are the one category exception: they are offered through a
  staged construction flow whose later stages have no route of
  their own, and Atlas does not import the stage relationship, so
  when any current Constructor recipe has a route besides its own
  recipe, every current Constructor recipe counts as routed
  through that flow. The extractor flag only covers recipes with
  no CraftData category or on the blacklist, so cut recipes that
  keep their category were missed; no item names are listed. Show
  Legacy Recipes adds that legacy group to the full list and Show
  Only Unused lists exactly that group; with neither on, legacy
  rows do not show at all, selected or not, and a selected current
  row never leaks into Show Only Unused. Ingredient use only
  routes an item when the using recipe is itself routed, so cut
  recipes using each other do not rescue each other, and a
  blacklist signal is not overridden by world placement, the
  recipe itself, or an unreachable blueprint record. With incomplete evidence nothing is
  classified by absence, and only the extractor legacy flag hides
  a row. Encyclopedia `tech:` reference rows and Blueprints use
  the same graph: a crafted TechType with no route besides its
  own recipe is unused there too, and with complete evidence a
  blueprint row needs a reachable route, not merely a surviving
  route record. Evidence validation must match the shapes the
  producers actually write, including tech-info's normalised
  `item_size`/`container_size` cell pairs and `container_sizes`
  pair lists; rejecting a producer shape makes every fresh
  import's evidence incomplete and silently shows categorised
  cut recipes as current.
- STATIC bodies: a PDA body that is exactly `STATIC` is placeholder
  text. Only a route that grants the entry itself (default
  availability, authored PDA/terminal, game script, story/contacts/
  radio grant, item-analysis story goal) rescues it. Blueprint
  routes grant a TechType, not the entry, so scanning fragments, a
  databox, compound/analysis blueprint unlocks and locked reveals do
  not rescue a STATIC body; scanner records also survive for
  creatures that cannot actually be scanned.
- Obtained state: a real PDA entry counts as obtained only when its
  exact key is in the save encyclopedia dictionary (case-insensitive,
  as the game mapping is) or the entry is default-available
  (`unlocked` in the import). Knowing the blueprint, completing a
  fragment scan, analysing or holding the item does not add the
  encyclopedia entry in game code. Object Reference `tech:` rows are
  TechType records, so tech evidence is used for those instead.
  Below Zero save semantics are unproven.
- Scanner semantics: the encyclopedia entry is added on the first
  completed scan; the blueprint unlocks when the scan count reaches
  `totalFragments` (clamped 1..30), whether or not the target is
  flagged as a fragment. The first scanner record per TechType wins,
  as do the first analysis record per trigger and the first compound
  record per target; later duplicates never fire in game.
  Classification by absence, including legacy-only TechTypes and
  crafting rows, requires complete evidence: all six files present
  as bounded regular files, nested records matching the shapes their
  producers write, supported schema versions, nonempty record sets
  where the producer guarantees them, and cross-references resolving
  between files (identifier keys against world types, recipe
  ingredients against recipe IDs, and TechTypes against the planning
  enum). When a manifest is present it must name the same game as
  the world metadata and, when it carries a file index, match every
  evidence file's size and SHA-256; a file changing while the
  snapshot is read also makes it incomplete. Anything less hides
  nothing. Placeholder title and body markers still apply to
  `tech:` reference entries. A PDA body that is exactly `STATIC`
  is placeholder text, never an in-game entry, and counts as
  unused even when scanner records name the entry, because scanner
  records survive for creatures that cannot actually be scanned;
  only a non-scanning acquisition route (story, default, script
  grant) proves such an entry is really obtainable. Alias
  TechTypes pointing at one entry do not duplicate its scan
  routes or item statistics in the detail view. Encyclopedia
  acquisition joins scanner, default, analysis, compound,
  structured event blueprint unlocks (mode 0 labelled as a locked
  PDA reveal, never an unlock), authored PDA/terminal story-goal
  triggers from the targeted prefab scan, overlay PDA pickups
  and databox sites, and literal script grants. A PDA entry
  whose imported details record recovered no acquisition route
  is classified unused by that absence only when the details
  provenance proves acquisition coverage complete. Current
  imports report coverage incomplete (placement, dynamic script
  grants and runtime conditions are not proven), so no-route
  entries stay visible: a real-data audit on 23 December 2026
  found 95 no-route entries, most of them ordinary obtainable
  logs, before the authored PDA/terminal and databox joins.
  The details provenance separates keys that name a PDA log goal
  with no encyclopedia counterpart (`pda_log_only_keys`, expected,
  since the two catalogues overlap only partly) from keys that
  name an encyclopedia entry directly but do not resolve
  (`unresolved_keys`, with `unresolved_sources`), and records
  per-entry route counts, no-route entry IDs, route-method
  counts and overlay databox/PDA site counts, so a reimport shows
  whether a missing method is an extraction gap or a join gap.
  None of that makes coverage complete: authored terminal and
  data-download placement, dynamic script grants and runtime
  conditions still have to be proven before `complete` may turn
  true and no-route entries may hide.
- Why: a scanner record and prefab can survive after the object stops
  being placed or spawned. Absence from world entities alone is not
  enough, because authored scene objects, creatures, fragments and
  story objects can also be absent from that list.
- Evidence: Mercury Ore and Basalt Outcrops have scanner records and
  resource prefabs, but no world identifier, spawn candidate,
  field-guide source or current crafting route in the imported data
  checked 23 December 2026; Mercury Ore is used only by a legacy
  recipe. The same check leaves the other scanner-only entries without
  world identifiers visible, including fragments, precursor objects,
  the Sea Emperor, Cuddlefish, Crashfish, Blood Grass and Stalker
  Teeth. Hatching Enzymes Old has a `STATIC` body with no acquisition
  or TechType, and the Sea Emperor Leviathan entry has the same
  body with scanner routes for two alias TechTypes although the
  emperor cannot be scanned, checked 23 December 2026. A
  Subnautica-only acquisition probe on 24 December 2026, run
  before that evening's event-recovery change and before full
  reimports of either game, found 285 of 323 encyclopedia
  entries with a route and 38 without; 12 of the 38 carry
  placeholder titles, and most of the rest are authored
  terminal or data-download entries whose placement join is
  not yet proven, alongside already-known orphan entries.
  That is a single-game, pre-reimport snapshot, not a
  full-data conclusion for either game.
- Remove by: importing an authored spawn/loot graph that directly
  records every normal route to a scanner target, including nested
  authored objects and runtime spawners, then classifying by that
  graph without component-name evidence.

## Blueprint source sprite names

- Where: `tools/extract_crafting_icons.py` (`UI_ICON_NAMES`,
  `UI_ICON_ATLAS`).
- Rule: blueprint unlock sources use exact extracted sprite names:
  `PDA` for default, `Fragment`, `Scanner`, `Databox`, `Hand`,
  `Radio` for events, and `unknown` for other routes. Compound
  unlocks have no sprite and show each required blueprint's own
  unlock icon. No drawn substitutes.
- Why: substring matching picked wrong sprites (`ScrollHandle` for
  hand, `SignBlueprint` for compound).
- Evidence: sprite inventories from both games, checked 21 December
  2026. No generic blueprint sprite exists in either catalog.
- Remove by: an authored mapping from unlock type to sprite in the
  game data, if one is ever found.
- Global-search PDA destination sprites are code-proven, not
  candidates: `uGUI_PDA.SetTabs` loads
  `SpriteManager.Get(Group.Tab, $"Tab{item}")` per `PDATab`,
  `Group.Tab` is the `Tabs` atlas, Blueprints is
  `PDATab.Journal` (`TabJournal`) and Encyclopedia is
  `PDATab.Encyclopedia` (`TabEncyclopedia`). Strict Tabs-atlas
  membership; absence fails the icons import loudly. The
  voice-log entry icon (`PDAData.defaultLogIcon`) and HUD food
  icon are asset/scene-authored with no code-visible name, so
  those slots stay empty; `TabLog` is the Log tab icon and is
  never substituted for the voice-log entry icon.

## Sunbeam handler references

- Where: `tools/extract_events.py`.
- Rule: Sunbeam arrival, countdown and destruction conditions are
  read from the serialized `StoryGoalCustomEventHandler` fields and
  its decompiled handler, including the `OnPlayRadioSunbeam4`
  prerequisite when the handler code contains it. The same handler
  evidence adds the disable-gun route (the handler's
  `gunDeactivate` goal, used at the alien weapon terminal after
  curing the infection), the cancellation route when the final
  Sunbeam message is still pending on the radio, and the
  infection-reveal animation effect on the self-scan goal that
  invokes it. Each is only added when the handler code contains
  the corresponding call.
- Why: the Sunbeam sequence is driven by that handler, not by the
  global goal tables alone, and the terminal component only
  observes the disable-gun key rather than triggering it.
- Evidence: serialized handler fields plus decompiled code checked
  at import; the prerequisite is only added when the code text
  contains the key. Decompiled handler and terminal checked
  26 December 2026.
- Remove by: general extraction of handler-driven sequences for
  every custom event handler type.

## Hardcoded prefab classIds

- Where: `tools/augment_object_catalog.py`.
- Rule: a small set of prefab classId GUIDs is named in code with
  the role each one fills. A missing GUID fails the import loudly
  with the role named.
- Why: those prefabs cannot be identified reliably from names or
  components alone.
- Evidence: each GUID is verified present in `prefabs.db` at import;
  absence means the game data changed.
- Remove by: identifying those prefabs from authored component or
  catalog data instead of GUIDs.

## Blueprint unlock type numbers

- Where: `tools/extract_events.py`, `tools/below_zero_reference.py`,
  `tools/extract_planning.py`, `tools/extract_base_planner.py`,
  `tools/extract_encyclopedia_details.py`,
  `src/companion/timeline.rs`, `src/events.rs`, `src/planning.rs`.
- Rule: in `OnGoalUnlockData` blueprint entries, `unlockType` 0
  (Locked) reveals the blueprint as locked in the PDA at zero
  fragment progress, with no unlock. `unlockType` 1 (Available)
  grants the blueprint. Other values are shown as unknown, never
  as progress. The current effect sentence for mode 0 is
  `Reveal locked blueprint in PDA: <name>.`; parsers also accept
  the older `Add blueprint to PDA list:` and `Add scanner
  blueprint progress/unlockable:` sentences for the same mode, and
  `Make blueprint available:` for mode 1, so older imports keep
  working without a reimport.
- Why: the serialized dump carries the number, not the enum name,
  so the mapping has to be stated in code.
- Evidence: decompiled Subnautica `Story.UnlockBlueprintData`
  inspected 26 December 2026: the enum is `Locked, Available`, and
  `Trigger()` calls `PDAScanner.AddByUnlockable(techType)` for
  Locked (a partial scanner entry at zero progress for every
  scanner record whose blueprint is the tech, or for the tech
  itself) and `KnownTech.Add(techType)` for Available. An earlier
  version of this rule had the enum names backwards (Available 0,
  Unlock 1) from imported-data inference alone; the classification
  (mode 0 is not an unlock route, mode 1 grants) was already
  correct, only the names and wording were wrong. Mode 0 entries
  in imported data checked 22 December 2026 include the Lifepod
  17 crew log naming the mobile vehicle bay, bioreactor and
  propulsion cannon, and the Lifepod 19 log naming the
  unobtainable hardened blade. The Below Zero
  `UnlockBlueprintData` enum has not been inspected (no Below Zero
  assembly available), so applying the same numbers there is
  unproven; Below Zero imports use the same sentences so the
  shared parsers keep working either way.
- Remove by: reading the enum names from decompiled
  `Story.UnlockBlueprintData` at import and mapping by name, per
  game.

## Batch and chunk grid strides

- Where: `src/grids.rs` (`BATCH_GRID_SIZE`, `CHUNK_GRID_SIZE`), used by
  the desktop and web map Grids sections and the seam welder's tile
  coordinates; `batch_at` in `src/lib.rs` uses the same 160 m batch
  stride for layer classification.
- Rule: source batches are 160 m cells and Scanner Terrain chunks are 128 m
  cells, both counted from the imported world origin. Chunk labels
  therefore name the same indices as `Chunk-x-y-z` tile keys.
- Why: no imported file records either stride, so the Batch Grid and
  Scanner Terrain Grid cannot derive the strides from metadata. The chunk
  phase follows the seam welder, which places tile-key boundaries at
  `origin + index * 128 m`.
  Cave Batch Grid cells and Import Tile Grid footprints do come from
  imported data (`cave-batches.json`, `mesh3d/index.json`).
- Evidence: batch keys and cave batch indices only classify correctly
  at 160 m from the origin, and `Chunk-x-y-z` tile keys only weld
  correctly at a 128 m stride; both have been load-bearing in the
  importer and viewer since before the grids existed.
- Remove by: recording batch and chunk geometry in imported metadata
  during extraction, then reading the strides and phase from there.

## Derived optional grid definitions

- Where: `src/grids.rs` (`OPTIONAL_GRID_SIZE`, `HEIGHT_SLICE_BAND`,
  `height_slice_cells`, `world_edge_cells`, `spawn_density_cells`,
  `scanner_coverage_cells`), used by the desktop and web map Grids
  sections.
- Rule: Height Slice, Scanner Coverage, Spawn Slot Density and
  World Edge/Void grids use 128 m cells counted from the imported
  world origin, and edge cells are clipped to the imported world.
  Height Slice reports the 100 m surface height band containing the
  most non-void raster samples in each cell. Scanner
  Coverage outlines every cell a placed scanner's horizontal range
  disc reaches with positive area, fills only the disc area clipped
  to the world, and labels each cell with the number of scanners
  reaching it plus the percentage of the cell covered by at least
  one disc, with overlapping discs counted once in that percentage.
  Spawn Slot Density counts eligible imported slots
  (positive density) per cell, regardless of current filters; it is
  a count, not an area-normalised density. World Edge/Void reports
  the fraction of raster samples in each cell whose imported biome
  is a void or world-edge biome.
- Why: these are presentation aggregations, not imported geometry.
  The cell and band sizes are Atlas choices, so they are stated here
  rather than presented as game data. Scanner Coverage is a map-plane
  projection; actual scanner coverage is spherical, so vertical
  separation still matters for any real target.
- Evidence: height and void cells are computed from the imported
  surface height and biome rasters, spawn density from imported slot
  positions and densities, and scanner coverage from placed scanners
  plus imported scanner range rules. Missing surface heights, a
  missing void biome, or missing scanner rules disable or empty the
  relevant grid instead of inventing data.
- Remove by: recording native height-slice, scanner-coverage,
  spawn-density or world-edge cell geometry in imported metadata if
  the game data ever carries it, then reading that geometry directly.

## Biome Map tint over neutral depth presets

- Where: `src/maps.rs` (`biome_tinted_params`, `depth_pixels`), the
  web layer bake in `src/web_map.rs`, and the 3D/export shader
  uniforms in `src/map3d/gpu.rs`.
- Rule: when the Biome Map toggle is on, biome tinting wins over a
  depth preset's neutral flag and zero pigment at render time, on
  desktop, web, 3D and export. Raster pigment strength is floored
  at the original desktop strength of 1, stronger preset or custom
  pigment is kept, and depth shading itself is unchanged. Stored
  preset values are not modified. When Biome Map is off, the
  preset's neutral grey is preserved exactly.
- Why: Biome Map is an explicit user toggle. Neutral presets such
  as Reference and Flat Depth previously overrode it silently, so
  enabling Biome Map appeared to do nothing under those presets.
- Evidence: Reference and Flat Depth carry `neutral: true` with
  pigment 0; before this rule the desktop depth texture, web
  `depth` bake and 3D shader all desaturated regardless of the
  Biome Map toggle. Checked 23 December 2026.
- Remove by: giving each preset an explicit biome-tint strength in
  its own values and removing the render-time floor, if preset
  authors ever need tint below the original desktop strength while
  Biome Map is on.

## Void biome names and Trim Map Edge

- Where: `src/maps.rs` (`void_biome`, `trim_inside`), used by the
  desktop trim mask, 3D and export GPU discard, crater/world outline,
  depth relief range and derived grids.
- Rule: a biome name whose alphanumeric lowercase form ends in
  `void`, or equals `worldedge`, names the area outside the playable
  world. That label alone does not mask imported terrain. Desktop
  and web depth rasters shade every finite imported height; only
  Trim Map Edge, off by default, applies the void mask as a cut.
  Biome borders, the crater/world outline and that cut follow exact
  raster cell edges. The web map excludes the Trim toggle, so it
  follows the desktop Trim-off default. Depth
  Void Exclusion controls only whether void heights enter the
  relief range, not whether finite void terrain is drawn.
- Why: authored terrain mesh and height raster extend past the
  crater/world edge into void-labelled cells. Baking the void mask
  into depth pixels trimmed the map by default even when Trim Map
  Edge was off.
- Evidence: Subnautica uses `void` and Below Zero uses `waterVoid`
  in imported metadata; the suffix form also covers `tundraVoid`
  and future variants without hiding names such as `voidShallows`.
  Earlier mesh-depth prototype sidecars masked void cells to
  background; current sidecars preserve finite void terrain and
  treat those earlier sidecars as stale.
- Remove by: recording an explicit outside-world flag per biome in
  imported metadata during extraction, then reading that flag
  instead of matching biome names.

## Corridor connection caps

- Where: `src/base_planner.rs` (`build_instances`), with corridor
  `mesh_parts` produced by `tools/extract_base_planner.py`.
- Rule: a corridor wall part is the authored closed `CorridorCap` for
  that connection face. When another placement connects to the face,
  the cap is omitted; corridors have no separate collar mesh. Room-like
  wall parts without collar geometry in an old catalogue are still kept,
  so an outdated export does not lose a complete wall panel.
- Why: planner catalogues imported before this label existed do not
  mark corridor caps differently from room wall panels, so the runtime
  also uses the imported `Corridor` cell type to tell them apart.
  Keeping a connected cap leaves its tube protruding into the
  neighbouring piece, which is especially visible in imported saved
  bases with many corridor joins.
- Evidence: the extractor builds every corridor wall part from
  `CorridorCap` and now labels it `connection_cap`, while room,
  large-room, moonpool and map-room wall parts get a separate
  `connection_mesh` collar.
- Remove by: requiring a reimported planner catalogue with the
  `connection_cap` label, then keying only off that label.

## Control Room wall-part layout

- Where: `tools/extract_base_planner.py`
  (`append_wall_geometry`), `src/base_planner_rules.rs`
  (`normalize_piece`).
- Rule: planner wall geometry is tracked where it is appended, not
  assumed to be the final geometry entries. The Below Zero Control
  Room appends module geometry after its two cover sides. Older
  catalogues with the resulting shifted labels (first cover fixed,
  second cover slot 0, module slot 1) are repaired in memory, but
  their baked connection collar is dropped because it belongs to the
  wrong wall; the closed cover is retained until Base Planning data
  is reimported.
- Why: deriving the wall range from the end of the geometry list put
  the Control Room connection collar on the unconnected side and
  could omit its module geometry at the connected side.
- Evidence: the extractor assembles Control Room geometry as body,
  cover sides, then `ControlRoomModuleGeometry`; its face records
  provide the two wall slots in cover order.
- Remove by: requiring a reimported planner catalogue, then deleting
  the old-catalogue repair in `normalize_piece`.

## Built ladder halves and face anchors

- Where: `tools/extract_base_planner.py` (`ladder_mesh_parts`),
  `src/base_planner_rules.rs` (`ladder_face_transform`,
  `ladder_render_transform`), `src/base_planner.rs`
  (`attachment_mesh`, `build_instances`).
- Rule: a ladder's visible geometry is two authored generator pieces,
  a Top half in the lower cell and a Bottom half in the upper cell,
  per parent type (room, large room, corridor). The extractor
  combines both halves into one mesh variant anchored at the lower
  cell. Perimeter ladder cells offset the ladder toward the room
  centre (1.577 m in a multipurpose room, 1.6 m in a large room) and
  rotate it to face inward, matching the game's RoomFace records;
  corridor ladder pieces keep identity rotation. When an attachment's
  parent is the upper room (nothing stacked above the ladder cell, a
  placement below it), the combined mesh shifts down one layer.
- Why: the Habitat Builder ghost prefab is a single untextured model
  with a white default material, so ladders imported from it render
  white and centred on the cell instead of aligned with the floor
  opening. The attachment record does not say which room of the pair
  owns the ladder, so the render anchor infers it from the stacked
  placements; imported saved bases attach to the lower room.
- Evidence: `Base.BuildRoomGeometry` / `BuildLargeRoomGeometry` /
  `BuildCorridorGeometry` spawn `RoomLadderTop`/`RoomLadderBottom`,
  `LargeRoomLadderTop`/`LargeRoomLadderBottom` and the corridor
  ladder pieces at the face records' localOffset and rotation, and
  `LoadPieces` resolves those pieces to the built ladder prefabs.
  Catalogues imported before this change carry only the ghost mesh,
  so the material fix needs a Base Planning data reimport; the
  anchor correction applies to the ghost mesh too.
- Remove by: recording the ladder's owning direction in the
  attachment record and importing per-face ladder transforms with
  the planner catalogue, then dropping the stacked-placement
  inference and the hard-coded offsets.

## Importer resource trust boundary and robustness caps

- Where: `src/setup.rs` (`REQUIRED_RESOURCES`, `validated_resources`),
  `src/setup_runner.rs`, `src/process.rs`, and the validator and
  save/planner limits named in those files.
- Rule: Atlas executes importer scripts only from an explicitly
  configured root, a known packaged layout beside the executable, or
  a source checkout identified by the executable sitting under its
  `target/` directory. Current-directory and compile-time manifest
  fallbacks require `ATLAS_DEV_RESOURCES=1`. A root must contain the
  full required core file set, and the root and required paths must
  not be symlinks. A bundled Python symlink is accepted only when it
  resolves inside that validated root.
- Why: importer scripts and the bundled interpreter are code. The
  directory Atlas happens to be launched from, or a stale checkout
  path, must not silently become that code.
- Evidence: packaged layouts are `Contents/Resources/atlas-distribution`
  on macOS and `resources/atlas-distribution` elsewhere, from
  `distribution/package_release.py`; source builds run from
  `<checkout>/target/<profile>/`.
- Caps: subprocess line, retained-event, log-file and validator
  file-size limits, plus planner/save entry limits, are Atlas-chosen
  robustness bounds rather than game facts. They are named beside the
  code that enforces them and should be raised only with evidence a
  legitimate import or save exceeds them.
- Remove by: signing or hash-pinning the complete resource tree and
  verifying it before execution, which would make layout trust less
  load-bearing.

## Biome Mesh reconstruction caps and picking

- Where: `src/biome_mesh.rs` (`MAX_DEVIATION`,
  `THIN_MAX_DEVIATION`, `CUT`, `THIN_CUT`, `BiomeMesh::region_at`),
  used by the desktop surface map only.
- Rule: a smoothed boundary branch stays within 0.42 raster cells
  of the raw staircase, or 0.20 cells beside a one-cell-thick strip
  of either neighbouring biome. Chaikin corner cutting uses a 0.25
  cut fraction, or 0.12 beside a thin strip. Junction vertices
  (boundary degree other than two), raster-perimeter vertices and
  vertices where thin meets non-thin are never moved. Hover and
  click picking in Biome Mesh mode is polygon membership, with a
  point exactly on a shared boundary resolving to the lowest biome
  index among the containing faces. Other layers, the web map, the
  3D map, exports and all counts keep native raster lookup.
- Why: the caps are below half a cell, so a smoothed branch cannot
  cross the parallel boundary on the other side of a one-cell
  peninsula, island or corridor, and pinned junctions keep every
  branch meeting at one shared point. Polygon picking keeps hover
  and click consistent with the drawn fill where smoothing moved a
  boundary across a cell corner.
- Evidence: synthetic junction, peninsula, island, corridor, hole,
  pinch and random-grid tests in `src/biome_mesh.rs` check shared
  junction points, cell accounting, smoothed area against cell
  counts, triangulation area against ring area, and cell-centre
  lookup, checked 23 December 2026. Real imported grids have not
  been checked yet.
- Remove by: deriving biome polygons during import from authored
  biome geometry, if extraction ever exposes it, instead of
  reconstructing them from the raster at display time. The
  24 December 2026 AtmosphereVolume probe exposed prefab definitions
  only (685 across both games, 219 shared, no placement or collider,
  zero raster cells sampled), so it does not meet that bar; placed
  instances recorded in `extraction-report.json` on world import are
  the next evidence step, and authored-versus-raster agreement stays
  unmeasured until a reimport supplies them.

## Mesh Depth surface band and void preservation

- Where: `src/mesh_depth.rs` (`SURFACE_BAND_MARGIN_M`,
  `select_surface_height`, sidecar `void_semantics`).
- Rule: a mesh hit is kept only inside the imported surface height
  grid's local 3 × 3 band expanded by 6 m in non-void biomes;
  outside the band, and for no-hit columns with a finite grid
  height, the grid height fills the pixel and is counted. Finite
  terrain in void or world-edge biomes is preserved exactly as hit
  and shaded; Trim Map Edge is an opt-in display mask applied by
  desktop and export, never baked into the sidecar.
- Why: the imported detail tiles are a vertex-clustered viewing
  mesh containing underground geometry, with no surface/cave
  classification. Topmost selection alone ghosts cave roofs and
  seabed through surface holes, while masking void terrain in the
  heights would bake a display choice into stored data and trim
  the map edge even with Trim Map Edge off.
- Evidence: the first real prototype run ghosted underground biomes
  through surface holes; with grid-guided selection, seam welding
  and discontinuity-aware shading, filled pixels fell to 1,946
  (about 0.0044% of covered pixels) in the rerun checked
  22 December 2026. The map-edge check on 23 December 2026 found
  unconditional void masking trimming terrain with the toggle off.
- Remove by: classifying surface triangles at extraction time, so
  the sidecar can be built from surface geometry directly with no
  height-band safety net.

## Display-name mappings

- Where: `src/planning.rs` (`construction_source`),
  `src/map_screen.rs` and `web-map/app.js` (Technical Details
  property labels), `src/companion/timeline.rs` (`condition_name`,
  `effect_name`), `src/companion_data.rs` (`food_group`).
- Rule: object and piece names are the imported game names, with
  Prefer IDs as the only deliberate substitution. The former
  `piece_name` rename of "I compartment" and "I-shaped
  compartment" to "Straight compartment" was removed on
  23 December 2026; the piece shows its imported name, in the
  same letter style as "T compartment". The remaining manually chosen mappings
  rename categories, property keys or sentence wording, never an
  object or piece:
  - Crafting category to construction source is only a fallback
    for imports without nested CraftTree `menu_paths`; new imports
    use the imported station and Expand-node hierarchy.
  - Technical Details property keys "FleeOnDamage" to "Escape"
    and "DropTool, Bleeder damage" to "Damage to attached
    bleeders", with the raw key kept on hover.
  - Timeline wording "TechType" to "item" and "game-time
    seconds" to "seconds" inside condition and effect sentences.
  - Food/Garden group labels such as "Cooked Food" to "Cooked"
    "Raw materials" to "Raw", "Snacks and Rations" to "Other Food", and
    "Miscellaneous"/"Decorative" to "No Known Use".
- Why: these strings are Atlas's own grouping and explanatory
  labels. Older imported data carries category and property keys
  without menu hierarchy or a readable sentence, so the mapping is
  the presentation layer's vocabulary rather than a renamed game
  object.
- Evidence: display-name audit, 23 December 2026, covering Rust,
  Python importer/tools, web map, docs and tests. Formatting-only
  helpers (title casing, camel-case spacing, numbered-suffix
  spacing, duplicate-name disambiguation and Prefer IDs) do not
  change which name is shown and are not listed here.
- Remove by: importing the crafting station, readable property
  names and group labels from the game data, so no category or
  key mapping is needed.

## Power Load Planner assumptions

- Where: `src/planning.rs` (`load_planner`, `solar_average_daylight`,
  `night_seconds`, `runtime_seconds`, `fuel_items_per_day`), reusing
  `forecast_generators` and `daylight_factor`.
- Rule: the planner uses only imported fields – Tools `fuels`,
  `reactor_rates` and `day` (`seconds`, `sunrise`, `sunset`), and Base
  Planning `energy` rates, capacities, solar depth curve and charger
  fields. No generation rate, storage capacity, fuel value or day
  length is hardcoded; a missing field makes that result unknown and
  it is listed under Unknowns. The explicit modelling assumptions
  are:
  - Solar daylight follows the existing smooth sunrise-to-sunset
    sine profile, so daily-average solar generation is peak rate
    times `2 * (sunset - sunrise) / pi`. Biome sunlight, caves,
    clouds and local light are not modelled.
  - Night survival simulates one game day starting at sunset with
    constant load and fuelled reactors at their imported rate. Each
    generator fills only its own imported capacity. Counted
    generators have no placement order, so demand drains Solar
    Panels, Thermal Plants, Bioreactors, then Nuclear Reactors.
    Base Planning instead drains in plan placement order. Fuel
    running out mid-day is not simulated; fuel runtime is reported
    separately.
  - Fuel accounting simulates per-generator burn at the user load
    target: a reactor burns only energy accepted into its own
    storage, in the drain order above, so a full reactor burns
    nothing and surplus generation never fills another generator.
    First-day burn starts at sunset with the chosen initial charge;
    steady burn carries charges through repeated days until the
    daily burn settles. Runtime divides loaded fuel energy by
    steady burn, with initial charge credited or debited by the
    first-day-versus-steady burn difference. Only when day-cycle or
    generator data is missing does it fall back to daily-average
    net drain, labelled Average Fuel in the UI.
  - Reactor fuel storage is imported from reactor code: a grid
    reactor's `ItemsContainer` dimensions (fuel fit is whole items
    tiled without rotation, matching `ItemsContainer` fixed item
    dimensions) or an equipment reactor's named slot count (one
    fuel item per slot whatever its inventory size, so per item is
    per slot). Fuel item sizes come from TechData, with the game's
    1×1 default where TechData carries no size. Whether a fuel is
    renewable is not imported: the user enters how many items are
    loaded, and renewable is a user tick box shown as unknown until
    ticked.
  - One Thermal temperature and one Solar depth apply to every
    counted unit in the planner; per-plant temperatures stay on the
    Thermal Plant tab. Thermal sliders use 0–100 °C, the imported
    generation range's top end in the checked game.
  - Charger load assumes a full set of partly discharged standard
    batteries or cells, and Moonpool/Recharge Platform load needs a
    vehicle battery capacity, imported standard or user-entered,
    matching Base Planning.
- Why: the imported tables carry rates, capacities, day timing and
  reactor fuel storage but not local light or fuel renewability, so
  those parts are either modelled with the stated shape or left
  unknown rather than filled in from outside knowledge.
- Evidence: decompiled `BaseBioReactor` (code-built
  `ItemsContainer` grid), `BaseNuclearReactor` (named equipment
  slots), `TechData.GetItemSize` (1×1 default) and
  `DayNightCycle`/`DayNightLight` (local light is a serialized
  light curve, not the sine profile), checked 26 December 2026.
  Drain order evidence, checked 28 December 2026 in a public
  decompiled `Assembly-CSharp` copy (not version-stamped, so not
  proof from a specific install): `PowerRelay` offers demand to
  inbound sources sequentially in connection-list order, each
  generator fills only its own `PowerSource` capacity, and
  reactors burn fuel only for their own storage headroom. Exact
  order after save reload or through Power Transmitters is
  runtime-dependent; Base Planning placement order and the Load
  Planner listed order are the labelled assumptions.
- Remove by: importing fuel renewability and the serialized
  local-light/daylight curves from the game data, then simulating
  fuel depletion inside the day cycle.

## Base site score

- Where: `src/companion/sites.rs` (`site_score`, `decay`).
- Rule: the Base Locations site score is an Atlas estimate, not a
  game rule. Resources weigh 40, solar 20, thermal 20 and safety
  20, renormalised over the parts with imported evidence. Material
  units decay as `1 / (1 + (distance / search radius)^2)` and
  saturate as `100 * (1 - exp(-units / 50))`; thermal saturates
  over 300 m from the nearest imported vent or geyser; safety
  saturates over five expected hostile fauna in the search
  radius. Hostile means proactive aggressive/attack behaviour
  components in the encyclopedia-details import; bite, attack or
  melee damage fields are capability only, and defensive
  retaliatory-only fauna never count toward safety. Depth, radiation and
  entrances are shown but never scored: no imported rule says what
  depth is best, and the companion model has no entrance records,
  so nearest entrance stays unknown.
- Why: players asked for one comparable number per site, but the
  game files carry no site-quality formula. A transparent,
  labelled estimate with the evidence beside each part is more
  honest than an unexplained ranking, and unknown parts are
  excluded rather than scored as zero or perfect.
- Evidence: Base Locations already imported scanner radii, solar
  depth factor, vent placements, spawn expectations and tech-info
  damage fields; the score only combines those. Checked
  25 December 2026.
- Remove by: importing an authored site-quality or danger rule
  from the game data, including entrance records, and scoring
  from that instead.

## Base Locations expected categories

- Where: `src/companion/sites.rs` (`classify`, `compare`) and
  `src/companion_data.rs` (derived fauna sets).
- Rule: every amount is expected, never a slot count. Fixed
  placements count once; spawn slots count slots × spawn chance ×
  candidate count, so 1000 slots at 1% is 10 expected. Main
  categories are Outcrops, Materials, Deposits, Food
  Fauna, Passive Fauna, Hostile Fauna and Leviathans; Fragments,
  Data Boxes, Wrecks, Lifepods, Flora and Other are secondary.
  Category items are singular expected objects only. Expected Raw
  Materials separately combines chunk and deposit yields at their
  expected amounts, conversions such as metal salvage to titanium,
  harvest outputs and loose raw singles. Food fauna are fauna
  ingredients of non-legacy Cooked Food / Cured Food recipes.
  Leviathans come from the encyclopedia Leviathans category; a
  hostile-leviathan warning needs aggressive/attack behaviour
  components, so a melee component alone (sea treaders) does not
  warn. Aggression evidence is structured on import by
  `tools/fauna_aggression.py` from prefab components named in
  decompiled Assembly-CSharp (AggressiveWhenSeePlayer,
  AggressiveToPilotingVehicle, AggressiveWhenSeeTarget,
  AggressiveOnDamage, AttackCyclops, AttackLargeTarget,
  AttachAndSuck, EMPAttack, RangedAttack, DamagePlayer*), with
  aggression/bite/damage fields and attack curves retained;
  AggressiveOnDamage alone is defensive: listed with passive
  fauna under a Defensive badge and excluded from safety and
  nearest-hostile, with no per-species overrides. Older imports
  fall back to encyclopedia-details section titles, and older
  structured imports that recorded retaliatory-only fauna as
  hostile are corrected by their retaliatory flag. Fauna with no behaviour evidence are listed with passive
  fauna and counted as behaviour unknown. Fragments are blueprint
  scan-route TechTypes when planning data proves them.
- Why: players look for deposits, food, passive and hostile fauna
  and leviathans separately, and a slot is only a chance of a
  spawn, so slot counts would overstate every resource.
- Evidence: imported catalog kinds, drillable rules, recipes,
  encyclopedia categories and details behaviour components.
  Checked 27 December 2026 against the uploaded Subnautica
  metadata, catalog, recipes and encyclopedia details.
- Remove by: importing structured creature behaviour, leviathan
  class and fragment records for every entity, so no component
  names or recipe joins classify them.

## English event condition parsing

- Where: `src/saves.rs` (`condition_checks`), `src/events.rs`
  (`friendly_condition`, `friendly_effect`) and
  `src/companion/timeline.rs` (`condition_name`, `effect_name`,
  `delay`, `assess_route`).
- Rule: event conditions and effects are stored as the English
  sentences the extractor emits, and the runtime recognises only
  the exact wording it knows. Save checks parse
  `All prerequisite story goals completed: …`,
  `Story goal completed: …` and `Listen to radio message …`
  (the last as the `OnPlay…` goal) against the save's completed
  goals. Display wording also recognises the Sunbeam handler
  prefix, `Add … to inventory…`, the blueprint add/unlock
  prefixes, and a trailing `Then schedule after N game-time
  seconds.` delay. Anything else is shown as written and judged
  unknown, never as failed: dwell times, inventory actions and
  alternate routes cannot be verified from goal records.
- Why: older imports carry no structured predicate, only these
  sentences. Parsing exact known wording keeps the judgement
  honest; guessing at free text would mark conditions met or
  unmet on no evidence.
- Evidence: the extractor emits these exact sentences and the
  parsers above match them literally, checked 25 December 2026.
  `conditions_use_goal_evidence_and_preserve_unknowns` covers a
  recognised goal list, a radio goal and an unrecognised
  condition staying unknown.
- Remove by: importing structured condition/effect records
  (kind, goal, delay) from the game data and judging those
  instead of sentences. The extractor and all three parsers
  must change together.

## Drillable deposits

- Where: `tools/drillable_rules.py`, `src/resource_estimates.rs`
  (`is_deposit`, `resolve_name`, `for_entity`),
  `src/companion/sites.rs` and `src/mcp/reports.rs`.
- Rule: a TechType starting with `Drillable`, an imported
  `Acquisition method` of `Drilling`, or the presence of
  `Deposit resources` / `Yield per broken piece` marks a
  deposit, including prefabs with an empty TechType. A deposit
  is never counted as one loose pickup: with no recovered yield
  its expected yield stays unknown and it is named as an
  unknown yield rather than contributing zero or one. Expected
  yield is pieces × mean rolls × ordered-chance success
  probability: entries are tested in order and stop at the
  first success, rolls are a uniform integer range with an
  exclusive upper bound, and duplicate entries for one resource
  aggregate. Health per piece and chunk count are retained.
  Both kyanite deposits (`DrillableKyanite` and
  `DrillableKyanite_Large`, both empty TechType) stay separate
  by entity and resolve to loose Kyanite, the large prefab
  differing by piece count. Older imports without the expected
  field fall back to a guaranteed whole-deposit range only.
  Deposit TechTypes share localized names with their
  loose materials, so name resolution prefers a literal
  TechType, then a unique non-deposit title match, and refuses
  an ambiguous one.
- Why: counting a deposit as a pickup understates it, and
  inventing a yield overstates it. The serialized chance,
  per-piece rolls (upper bound exclusive) and renderer-piece
  count only establish a mean in the guaranteed single-resource
  case.
- Evidence: `tools/test_drillable_rules.py` and the
  `resource_estimates` tests, checked 25 December 2026,
  including a 0.35 chance producing no whole-deposit yield and
  a missing yield staying unknown.
- Remove by: importing a structured deposit record (resource,
  chance, rolls, pieces) for every deposit, so no name prefix
  or English field label identifies one.

## Partial import status exemptions

- Where: `src/data_manager.rs` (section row status).
- Rule: a section with some owned files missing is labelled
  `Partial`, except that a missing file ending in `icons.json`
  or `event-audio.json` does not by itself make the section
  Partial. Any other missing owned file still does.
- Why: icon and event-audio indexes are optional enrichments
  that older imports may not have; calling the whole section
  Partial for those alone would send users to reimport data
  that is otherwise complete.
- Evidence: the exemption is the literal suffix check in the
  row status, checked 25 December 2026.
- Remove by: recording per-file optionality in
  `importer/registry.json` and reading the exemption
  from the catalog instead of file-name suffixes.

## Import estimate fallbacks

- Where: `src/estimates.rs` (`map`, `section`,
  `section_time_range`, `mesh_depth`, `full_import`).
- Rule: import size/time estimates are planning ranges, not
  measurements of the user's machine. Measured centres are
  used where a profile or section was measured. The explicit
  fallbacks are: a map cell with no authored profile scales
  the Full Terrain 1 m centre by a power law (Scanner Terrain at 0.4 of
  that); Below Zero artifacts other than Full Terrain 1 m scale
  the measured Below Zero centre by Subnautica profile ratios;
  unmeasured model sections keep Subnautica centres; an unknown
  section key falls back by name (`model`, `texture`,
  `icon`/`image`, otherwise a small default) and an unknown
  section time range is `1-2min`; Mesh Depth assumes the
  compressed sidecar is about a third of the raw heights and
  scales time from one measured prototype run; a full import
  adds bootstrap and shared-core bytes once (no duplicated
  core profile), and discounts parallel addon time instead of
  summing it. Ranges widen centres by fixed factors (size
  0.85–1.15, time 0.65–1.5).
- Why: every import option needs a size and time before it
  runs, including combinations nobody has measured. A stated
  fallback is better than zero or a blank, as long as it is
  labelled an estimate and replaced when measured.
- Evidence: measured centres and their dates are recorded in
  the `estimates.rs` comments and tests, checked
  25 December 2026. Below Zero non-1 m profiles, some model
  sections and the Scanner Terrain centre are marked inferred there.
- Remove by: measuring each artifact and section per game from
  full-import logs and deleting the scaling and name-based
  fallbacks as centres become measured.

## Food charges

- Where: `src/companion_data.rs` (`Food.charges`),
  `src/companion_model.rs` (`item_uses`) and
  `src/companion/food.rs` (meal summary).
- Rule: a packed food item counts as as many uses as its
  imported Eatable charge count, but only when that count is
  a whole number from 1 to 1000. An absent, fractional, zero,
  negative or oversized count stays unknown: the item counts
  as one use in the meal total and, when a charge value was
  present but unusable, the total is flagged as unclear.
  Nutrition values apply per use, spread evenly through the
  trip like separate items.
- Why: a multi-charge item is eaten charge by charge, so
  counting it once understates it. Rounding a fractional or
  absent count into a use count would invent uses.
- Evidence: `multi_charge_items_count_each_use_once` covers
  whole, absent, zero, fractional and negative counts,
  checked 25 December 2026.
- Remove by: importing charges as a structured whole-number
  use count, so no validation fallback is needed.

## Garden seed reserve and knife yield

- Where: `src/companion_data.rs` (`garden_harvest`),
  `src/companion_model.rs` (`garden_projection`) and
  `tools/extract_field_guide.py` (seed and knife extraction).
- Rule: a crop's first-harvest yield comes, in order, from its
  imported harvest count, an imported output-link quantity, or
  knife cuts plus the final-cut bonus when both are single
  known whole values. Later regrowth cycles yield one item
  per plant per interval. One harvested item per plant is
  reserved for replanting only when an imported link proves
  the harvest can replant the crop: the effective output is
  the crop itself, or its imported harvest output is the crop.
  Seed and cutting identity follows the serialized
  `Plantable.plantTechType` link, never a name guess. Without
  that proof no reserve is subtracted and the plan says so.
  Knife damage and cuts are imported from the tool prefabs,
  never assumed.
- Why: reserving seed for a crop whose harvest cannot replant
  it understates the plan, and not reserving where it can
  overstates it. Only the authored links prove which case
  applies.
- Evidence: `garden_projection_reserves_seed_and_keeps_unknown_axes`
  and the field-guide tests, checked 25 December 2026.
- Remove by: importing a structured crop record (yield,
  regrowth, replant output) so the yield order and reserve
  proof are read directly instead of assembled from links.

## Web map exclusions

- Where: `web-map/README.md`, `web-map/app.js` and
  `src/web_map.rs`.
- Rule: the local web map mirrors the desktop Map, with these
  deliberate exclusions: themes (Atlas Dark palette only),
  terrain textures and their toggles (Terrain LOD and Trim Map
  Edge), Depth Map Settings, object models and Object Renders,
  save data, the Small Caves and Height Slice derived views,
  brine pools, temperature, alien arches, export, and Mesh
  Depth and Biome Mesh shading (the web map always uses the
  height grid and biome raster). Everything else, including
  defaults, grouping, counts and inspector behaviour, is meant
  to match desktop; a difference outside this list is a bug,
  not a web-only feature.
- Why: those parts need data the local server does not serve,
  or were excluded by request. Listing them keeps parity
  checkable instead of approximate.
- Evidence: the exclusion list in `web-map/README.md` and the
  server payload tests, checked 25 December 2026.
- Remove by: serving the excluded data to the web map and
  deleting entries from this list as each one reaches parity.

## Console command parameters

- Where: `importer/SchemaProbe/Program.cs`,
  `tools/extract_commands.py` and `src/companion/commands.rs`.
- Rule: commands are discovered from handler methods, command
  attributes and registration calls in the selected game's
  assembly, including callback delegates passed to a registration;
  no command list is bundled. Evidence follows the notification
  object into helper methods a handler forwards it to, bounded in
  depth and count. Parameter names, types and optionality are read
  from authored usage strings, argument-count guards, parser-helper
  calls that take the notification and an index, direct reads of
  the argument table or a local alias of it, and conversion calls
  applied to those reads. A parameter the handler converts in more
  than one way stays Text; literal flag arguments scanned for by
  name are listed as Flag. Literal values a parameter is compared
  or switched against are listed as its known values. Registration
  spelling wins over handler spelling where they differ only in
  case. A handler with no registration call is marked
  Not Registered and a registration with no handler No Handler,
  because the console only dispatches registered commands to a
  listener; attribute and callback handlers count as registered,
  and with no registration evidence nothing is marked. Allowed
  values are listed only where code proves them: literal
  equality/switch values, or the members of the enum type the
  handler converts the argument to, resolved in the handler's own
  namespace first (`Story.GoalType`, not the global namesake). A
  numeric range appears only where the handler clamps the parsed
  value (`Mathf.Clamp`/`Clamp01`/`Min`/`Max` with literal bounds);
  no clamp means no proven range and none is shown, so
  `warp`/`warpforward` show none. `biome`/`goto`/`gotofast` match
  against `TeleportCommandData.locations[].name`, a serialized
  asset rather than assembly data, so the importer dumps that
  asset (main/essentials bundles and resources.assets) and the
  extractor lists its names when the dump is found.
- Why: the game registers commands in code, not in a data table
  Atlas can read directly, so parameter meaning only exists in
  each handler's parsing code. Most handlers do not read the
  argument table directly: they alias it, call a parser helper, or
  forward the notification to a coroutine or shared routine, and
  reading only direct table accesses missed most parameters.
- Evidence: `tools/test_commands.py` synthetic handler bodies, and
  a local run of SchemaProbe plus the extractor against a real
  Subnautica Assembly-CSharp.dll on 26 December 2026: 248 commands,
  67 with parameters, up from 41 before this rule; of those, 226
  are reachable, 13 handlers are never registered and 9
  registrations have no handler, 7 parameters carry literal known
  values, 17 gain an enum domain (TechType, BiomeType,
  Story.GoalType, two Mode enums, NotificationManager.Group) and
  9 gain a clamped range. The biome/goto names are unproven until
  a Planning reimport dumps TeleportCommandData from a real
  install. Below Zero coverage is unproven until a Planning
  reimport runs there.
- Remove by: importing a structured command table if a game
  version ever ships one.
