# Targeted rules and explicit references

Atlas prefers general import logic derived from the game files. A few
places need a specific name, field or bundle rule because the general
data does not carry the answer. Each one is listed here with where it
is used, why it exists, the evidence for it, and how it could be
removed. If a rule is not in this document, it should not be in the
code.

## Empty PDA placeholder name prefixes

- Where: `tools/extract_events.py`, `tools/below_zero_reference.py`
  (`PLACEHOLDER_KEY`).
- Rule: an empty PDA catalogue entry whose key starts with `test`,
  `deprecated`, `unused` or `obsolete` followed by `_` or `-` is held
  back. It is published, labelled as a placeholder, only when story
  data in the import references it. Unreferenced ones stay hidden.
- Why: the catalogue alone cannot tell a reachable empty entry from a
  leftover placeholder, and showing every empty test entry as a real
  event is misleading.
- Evidence: Subnautica audit, 22 December 2026. `Test_Radio2` to
  `Test_Radio4` are catalogue-only with no assembly literals, while
  `Test_Radio1` is referenced by a teleporter terminal (below).
- Remove by: deriving reachability for every catalogue entry from
  serialized references and code, then publishing by evidence alone
  with no name rule.

## Targeted story prefab scan

- Where: `importer/import_game.py`
  (`targeted_story_prefab_bundles`), scanned by both event
  extractors from the `prefab-scan` dump folder.
- Rule: during the Events import, prefab bundles whose stem contains
  `terminal`, `teleporter`, `story` or `goal` are dumped so
  serialized StoryGoal trigger references inside them can publish
  referenced placeholders. The scan is capped at 256 bundles and
  fails loudly over the cap rather than scanning a subset. Results
  go through the asset export cache, so repeat imports reuse them.
- Why: the main Events dump does not include prefab bundles, and
  dumping all several thousand bundles does not belong in a cold
  import. Terminal and teleporter prefabs are where serialized
  story-goal triggers on usable objects live.
- Evidence: `precursorterminalwithteleporter` carries
  `PrecursorTeleporterActivationTerminal.onUseGoal` naming
  `Test_Radio1`, found by the full audit dump.
- Remove by: a catalog that maps prefabs to their component types,
  so bundles containing StoryGoal-field components can be selected
  by type instead of by stem name.

## StoryGoal field direction by name

- Where: `tools/event_reachability_audit.py`
  (`TRIGGER_FIELDS`, `LISTENER_FIELDS`, `LISTENER_FIELD`,
  `TRIGGER_FIELD`, `TRIGGER_STORY_GOAL_PARENTS`), and the listener
  prefixes in both event extractors.
- Rule: serialized dumps do not carry the code that consumes a field,
  so direction is inferred from the field name. Listener prefixes are
  `disableOn`, `branchOn`, `listenFor`, `prerequisite` and
  `triggerIf`. Custom-goal fields (`customGoal`, `customGoalText`,
  `enterCustomGoalText`, `customGoalOnEnter`), `onUseGoal`, and
  parents ending in `Goal` are triggers. Named trigger parents that
  do not end in `Goal` are `gunDeactivate`, `disableGun`,
  `sunbeamCancel`, `sunbeamDestroyEventInRange`,
  `sunbeamDestroyEventOutOfRange` and `auroraWarning` plus a number.
  Anything else stays unclassified.
- Why: counting a listener such as `disableOnGoal` as a trigger
  makes orphan goals look reachable.
- Evidence: `Goal_Disable_Gun` has 83 `disableOnGoal` listeners and
  real triggers on the disable-gun terminal and handler; the audit
  must reach its verdict through the triggers.
- Remove by: decompiling every component type with a StoryGoal field
  and classifying by whether its code schedules or observes the goal.

## OnPlay playback goals

- Where: `tools/event_reachability_audit.py` note,
  `tools/extract_events.py`, `src/companion/timeline.rs`,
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

## Sunbeam handler references

- Where: `tools/extract_events.py`.
- Rule: Sunbeam arrival, countdown and destruction conditions are
  read from the serialized `StoryGoalCustomEventHandler` fields and
  its decompiled handler, including the `OnPlayRadioSunbeam4`
  prerequisite when the handler code contains it.
- Why: the Sunbeam sequence is driven by that handler, not by the
  global goal tables alone.
- Evidence: serialized handler fields plus decompiled code checked
  at import; the prerequisite is only added when the code text
  contains the key.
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
  (Available) only adds the blueprint to the PDA list, with no
  fragment progress and no unlock. `unlockType` 1 (Unlock) grants
  the blueprint. Other values are shown as unknown, never as
  progress.
- Why: the serialized dump carries the number, not the enum name,
  so the mapping has to be stated in code.
- Evidence: mode 1 entries are the known full grants (Aurora
  repulsion cannon terminal, radiation suit on the Aurora
  explosion, precursor ion battery and cell, Neptune platform,
  hatching enzymes). Mode 0 entries are blueprints merely named in
  PDA logs, such as the Lifepod 17 crew log naming the mobile
  vehicle bay, bioreactor and propulsion cannon, and the Lifepod
  19 log naming the unobtainable hardened blade. Checked against
  imported data 22 December 2026; the decompiled
  `Story.UnlockBlueprintData` enum itself has not been inspected.
- Remove by: reading the enum names from decompiled
  `Story.UnlockBlueprintData` at import and mapping by name.
