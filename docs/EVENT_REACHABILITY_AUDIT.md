# Event reachability audit tool

`tools/event_reachability_audit.py` is a standalone Python 3 terminal
tool, separate from the Atlas GUI. It checks whether every story goal
defined in the game has any evidence that something can trigger it, so
orphan or deprecated-looking events (for example empty PDA catalogue
entries) can be told apart from goals triggered by prefabs, scenes or
code outside the global goal tables.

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
report then marks coverage incomplete and its verdicts are not
conclusive.

Optionally audit goal ids from an existing Atlas import as well, so
goals missing from the game tables still get a verdict:

```sh
python3 tools/event_reachability_audit.py "/path/to/Subnautica" \
  --events-json "/path/to/events.json" \
  -o ~/Desktop/subnautica-event-audit.zip
```

## What it collects

For each goal key, evidence rows of these kinds:

- `definition`: PDA catalogue entry, global goal-table entry
  (biome/item/location/compound/branching/ordered), or a serialized
  `StoryGoal` object
- `trigger`: a serialized goal field (`goal`, `triggerGoal`,
  `storyGoal`, and similar) in any prefab/scene/handler dump, a
  goal-table entry, or a serialized `StoryGoal` object
- `listener`: fields that only react to a goal (`disableOnGoal`,
  `branchOnStoryGoal`, `OnGoalUnlock`, and similar)
- `required`: compound/ordered preconditions naming the goal
- `code-literal`: the key as a string literal in decompiled story/goal
  types, with the call names on that line
- `assembly_literal_count`: raw UTF-16 literal occurrences in
  `Assembly-CSharp.dll`, the weakest evidence

Verdicts are `trigger-evidence`, `code-literal-only`,
`referenced-no-trigger`, `definition-only`, and `no-evidence`. The last
two mean no trigger was found in the scanned sources. They do not prove
a goal is deprecated: code can build keys dynamically, and the summary
states whether bundle coverage was complete.

## Privacy check before sending

The output zip contains `audit.json` and `summary.json`: goal keys,
component/type names, field names, bundle file names and verdicts only.
No dialogue text, game files, serialized values beyond goal keys, or
decompiled source are included, and paths are relative to the game
folder. Open `summary.json` first; its `no_trigger_evidence` list is
the short version.
