# Event reachability audit tool

`tools/event_reachability_audit.py` is a standalone Python 3 terminal
tool, separate from the Atlas GUI. It checks whether every story goal
defined in the game has any evidence that something can trigger it, so
orphan or deprecated-looking events (for example empty PDA catalogue
entries) can be told apart from goals triggered by prefabs, scenes or
code outside the global goal tables.

The specific name, field and bundle rules the audit and the event
extractors rely on are listed in
[TARGETED_RULES.md](TARGETED_RULES.md).

## Run

From the repository root:

```sh
cd ~/Desktop/atlas
python3 tools/event_reachability_audit.py "/path/to/Subnautica" -o ~/Desktop/subnautica-event-audit.zip
python3 tools/event_reachability_audit.py "/path/to/SubnauticaZero" -o ~/Desktop/below-zero-event-audit.zip
```

Use the folder containing `Subnautica.app`/`Subnautica_Data`, the `.app`
itself, or the data folder. The tool finds AssetStudioModCLI and
SchemaProbe from Atlas's own tool config
(`~/Library/Application Support/Atlas/tools/tool-config.json` on Mac, or `tools/tool-config.json` inside a custom data directory chosen in Settings)
if you have run an Atlas import once. Otherwise pass them explicitly:

```sh
python3 tools/event_reachability_audit.py "/path/to/Subnautica" \
  --assetstudio "/path/to/AssetStudioModCLI.dll" \
  --schema-probe "/path/to/SchemaProbe.dll" \
  -o ~/Desktop/subnautica-event-audit.zip
```

It dumps MonoBehaviours from every bundle and scene file, so a full run
can take a while. `--limit 3` smoke-tests the first three bundles; the
report then marks coverage incomplete and its verdicts are provisional.
Code coverage is reported separately: if SchemaProbe cannot decompile
one requested type, the rest are retried individually, the failed types
are listed, and verdicts without trigger evidence stay provisional
until a rerun decompiles them. Types with goal-named fields are
requested by metadata full name, including the declaring chain for
nested types (`Namespace.Outer+Inner`), because a nested type's leaf
name alone can be ambiguous.

Optionally audit goal ids from an existing Atlas import as well, so
goals missing from the game tables still get a verdict:

```sh
python3 tools/event_reachability_audit.py "/path/to/Subnautica" \
  --events-json "/path/to/events.json" \
  -o ~/Desktop/subnautica-event-audit.zip
```

## What it collects

For each goal key, evidence rows of these kinds:

- `pda-definition`: PDA log catalogue entry. On its own this says
  nothing about how the entry unlocks; scanning, known tech and code
  unlock most PDA entries without serialized trigger evidence.
- `encyclopedia-definition`: PDA encyclopedia catalogue entry, kept
  separate from log definitions so catalogue-only encyclopedia
  entries do not read as log orphans.
- `goal-table-definition`: global goal-table entry
  (biome/item/location/compound/branching/ordered). A goal-table entry
  is also trigger evidence.
- `trigger`: a serialized goal field (`goal`, `triggerGoal`,
  `storyGoal`, and similar), a goal-table entry,
  or a serialized `StoryGoal` object held in a trigger field such as
  `goal`, `onUseGoal`, `triggerOn*`,
  `storyGoalOnOpen`, branching `triggerIfTrue`/`triggerIfFalse`, or
  `data` on an `Ordered*` component
- `listener`: fields that only react to a goal (`disableOnGoal`,
  `branchOnStoryGoal`, `listenForGoal`, `OnGoalUnlock`, and similar),
  including a serialized `StoryGoal` held in a listener field. The
  parent field decides direction, not the `StoryGoal` type itself.
  In a branching entry, `branchOnStoryGoal` is the tested goal, while
  the selected `triggerIfTrue`/`triggerIfFalse` outcome schedules its
  StoryGoal.
- `required`: compound/ordered/branching preconditions naming the
  goal, including a branching entry's `trigger` and an ordered
  group's `triggerGoalKeys`
- `unclassified`: a goal-named field whose direction the field name
  does not establish, including `customGoal*` tutorial-goal fields,
  which belong to the separate tutorial goal system and never
  complete a Story goal. Purely numeric placeholder values in
  goal-named string fields are ignored rather than reported as goal
  keys. A few component fields whose names look like triggers are
  listeners in code (`PrecursorDisableGunTerminal.onPlayerCuredGoal`
  and `.gunDeactivate`, `PrecursorGunCentralColumn.disableGun`);
  those are explicit overrides, verified in decompiled Subnautica
  code, with Below Zero equivalents unproven.
- `code-literal`: the key as a string literal in decompiled story/goal
  types, with the call names on that line
- `assembly_literal_count`: raw UTF-16 literal occurrences in
  `Assembly-CSharp.dll`, the weakest evidence

Direction is an explicit field-name rule, because serialized dumps do
not carry the code that consumes each field. Anything the rule does not
cover stays `unclassified` instead of being guessed.

Verdicts are `trigger-evidence`, `code-literal-only`,
`referenced-no-trigger`, `pda-catalogue-only`,
`encyclopedia-catalogue-only`, `definition-only`, and
`no-evidence`. None of the no-trigger verdicts proves a goal is
deprecated: code can build keys dynamically, PDA entries unlock by
scanning or known tech, and `OnPlay*` playback goals are completed by
radio/dialogue playback code, so listener/precondition references
without a serialized trigger are expected for them. The summary lists
each verdict separately, states bundle and code coverage, and marks
verdicts `provisional` when either is incomplete.

An empty PDA placeholder can still have serialized trigger evidence.
For example, a catalogue entry with a delimited `test`/`deprecated` name token with no
message may be referenced by a prefab's `onUseGoal` field. The audit
reports that evidence as found. Atlas publishes such a placeholder,
labelled as a placeholder, when story data in the Events import
references it, and keeps unreferenced placeholders hidden. The Events
import does a targeted story prefab scan: prefab bundles whose stem
contains `terminal`, `teleporter`, `story` or `goal` are dumped (capped
at 256 bundles, failing loudly over the cap), so a placeholder
referenced inside one of those prefabs is published. A placeholder
referenced only inside a prefab outside that targeted scan is still
reported here but hidden in Atlas.

## Privacy check before sending

The output zip contains `audit.json` and `summary.json`: goal keys,
component/type names, field names, bundle file names and verdicts only.
No dialogue text, game files, serialized values beyond goal keys, or
decompiled source are included, and paths are relative to the game
folder. Open `summary.json` first. Read `pda_catalogue_only`,
`referenced_no_trigger`, `definition_only` and `no_evidence`
separately rather than as one orphan list, and check `provisional`
before drawing conclusions from any of them.
