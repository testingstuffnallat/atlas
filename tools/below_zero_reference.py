"""Below Zero's current reference roots and typed authored story graph.

Only selected-game serialized pointers establish current content. Exports remain
private; this module contains no copied game strings, values or source.
"""

from pathlib import Path
import argparse
import json
import re
import xml.etree.ElementTree as ET
from event_text import (
    LISTENER_FIELD_PREFIXES,
    PLACEHOLDER_KEY,
    _concise_event_title,
    clean,
)
from fs_utils import ensure_dir

# Placeholder references inside prefab bundles are not part of the
# Events dump, so a placeholder referenced only there stays hidden
# (see event_text.PLACEHOLDER_KEY).


def stage_main(game, destination):
    from addressables_catalog import load_game
    from extract_encyclopedia_prefabs import (
        dependency_index,
        prefab_dependencies,
        stage_bundle,
    )
    from game_layout import bundle_dir

    game, destination = Path(game), Path(destination)
    catalog = load_game(game)
    scenes = [p for p in catalog["m_InternalIds"] if p.lower().endswith("/main.unity")]
    if len(scenes) != 1:
        raise ValueError("Expected one selected-game Main scene")
    names = prefab_dependencies(catalog, scenes[0], dependency_index(catalog))
    ensure_dir(destination, parents=True, exist_ok=True)
    for old in destination.glob("*.bundle"):
        if old.name not in names:
            old.unlink()
    source = bundle_dir(game)
    for name in names:
        if not (source / name).is_file():
            raise ValueError("Missing Main scene dependency: " + name)
        stage_bundle(source / name, destination / name)
    return destination


def pointer(text, field):
    match = re.search(
        r"^\tPPtr<[^>]+> "
        + re.escape(field)
        + r"\n\t\tint m_FileID = (-?\d+)\n\t\tSInt64 m_PathID = (-?\d+)",
        text,
        re.M,
    )
    if not match:
        raise ValueError("Missing selected-game pointer: " + field)
    return int(match[1]), int(match[2])


def assets(folder):
    folder = Path(folder)
    rows = []
    for entry in ET.parse(folder / "assets.xml").getroot():
        name, ident, source = (
            entry.findtext("Name"),
            int(entry.findtext("PathID")),
            entry.findtext("Source"),
        )
        candidates = [
            folder / f"{ident}.txt",
            folder / f"{name} @{ident}.txt",
            folder / f"{name}.txt",
        ]
        path = next((p for p in candidates if p.is_file()), None)
        if path:
            rows.append(
                dict(
                    name=name,
                    ident=ident,
                    source=source,
                    path=path,
                    text=path.read_text(encoding="utf-8-sig").replace("\r\n", "\n"),
                )
            )
    return rows


def one(rows, **match):
    found = [r for r in rows if all(r[k] == v for k, v in match.items())]
    if len(found) != 1:
        raise ValueError("Missing or ambiguous selected-game asset: " + str(match))
    return found[0]


def current_roots(folder):
    rows = assets(folder)
    player = one(rows, name="Player")
    _, data_id = pointer(player["text"], "gameDataV2")
    data = one(rows, name="GameDataV2", ident=data_id)
    file_id, pda_id = pointer(data["text"], "pdaData")
    if file_id != 0:
        raise ValueError(
            "Current PDAData must be resolved within the GameData serialized source"
        )
    pda = one(rows, ident=pda_id, source=data["source"])
    return rows, player, data, pda


def select_current_pda(folder):
    """Alias verified Player.gameDataV2.pdaData for common import stages.

    The marker retains source identity for same-file encyclopedia image lookup;
    the original asset index and old PDA export are not rewritten.
    """
    folder = Path(folder)
    _, _, data, pda = current_roots(folder)
    target = folder / "PDAData.txt"
    if target != pda["path"]:
        # Materialised exports are hard-links into the shared cache;
        # unlink before writing so the entry is never mutated.
        if target.exists() or target.is_symlink():
            target.unlink()
        target.write_text(pda["text"], encoding="utf-8")
    marker = folder / "selected-pda.json"
    if marker.exists() or marker.is_symlink():
        marker.unlink()
    marker.write_text(
        json.dumps(
            dict(
                game_id="below-zero",
                story_version=2,
                name=pda["name"],
                source=pda["source"],
                path_id=pda["ident"],
                game_data_id=data["ident"],
            ),
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    return target


class Node:
    def __init__(self, kind="", name="", value=None):
        self.kind, self.name, self.value, self.children = kind, name, value, []

    def child(self, name):
        return next((n for n in self.children if n.name == name), Node())

    def get(self, name, default=None):
        value = self.child(name).value
        return default if value is None else value

    def array(self):
        size = self.child("size")
        if size.value is None:
            size = self.child("Array").child("size")
        entries = [n for n in size.children if n.name == "data"]
        expected = size.value or 0
        if expected != len(entries):
            raise ValueError(
                f"Incomplete serialized array {self.name}: {len(entries)}/{expected}"
            )
        return entries


def parse(text):
    root = Node()
    stack = [(-1, root)]
    for line in text.splitlines():
        if not line.strip():
            continue
        depth = len(line) - len(line.lstrip("\t"))
        line = line.strip()
        if line.startswith("["):
            continue  # Unity's array index marker shares indentation with its data.
        else:
            field, separator, raw = line.partition(" = ")
            pair = field.split(" ", 1)
            if len(pair) != 2:
                continue
            kind, name = pair
            value = None
            if separator:
                if raw in ("True", "False"):
                    value = raw == "True"
                else:
                    try:
                        value = json.loads(raw)
                    except ValueError:
                        value = raw
            node = Node(kind, name, value)
        while stack[-1][0] >= depth:
            stack.pop()
        stack[-1][1].children.append(node)
        stack.append((depth, node))
    return root.children[0]


def extract_events(dump, pda, language, tech_enum, output):
    """Follow only the current GameData story subsystem's authored pointers."""
    from extract_recipes import jsonc
    import hashlib

    dump, output = Path(dump), Path(output)
    rows, _, game_data, current_pda = current_roots(dump)
    links = json.loads((dump / "source-links.json").read_text(encoding="utf-8"))
    by_source = {}
    for row in rows:
        key = (Path(row["source"]).name, row["ident"])
        if key in by_source:
            raise ValueError("Ambiguous serialized story asset")
        row["node"] = parse(row["text"])
        by_source[key] = row

    def resolve(row, ref):
        file_id, ident = ref.get("m_FileID", 0), ref.get("m_PathID", 0)
        if not ident:
            return None
        source = Path(row["source"]).name
        if file_id:
            files = links.get(source, [])
            if not 0 < file_id <= len(files):
                raise ValueError("Unresolved current story external reference")
            source = Path(files[file_id - 1]).name
        result = by_source.get((source, ident))
        if result is None:
            raise ValueError(f"Missing current story asset {source} @{ident}")
        return result

    data = by_source[(Path(game_data["source"]).name, game_data["ident"])]
    manager = resolve(data, data["node"].child("storySubSystemPrefab"))
    if manager is None:
        raise ValueError("Missing current story subsystem")
    lang = jsonc(language)
    enum = {
        int(n): name
        for name, n in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)",
            Path(tech_enum).read_text(encoding="utf-8-sig"),
            re.M,
        )
    }
    records = {}
    coverage = {}
    placeholder_keys = set()

    # Story.GoalType order as verified for Subnautica (PDA, Radio,
    # Encyclopedia, Story), plus Below Zero's contact-call type 4
    # inferred from its serialized goals and call effects; the
    # Below Zero enum itself has not been inspected, so type 4 is
    # flagged rather than claimed verified. Calls is the honest
    # label for that bucket; Story is shown as Story Goals.
    KINDS = {0: "PDA", 1: "Radio", 2: "Encyclopedia", 3: "Story Goals", 4: "Calls"}

    def category_for(key, kind):
        if kind in KINDS:
            return KINDS[kind]
        # No serialized goalType recovered yet: a call/Alan key
        # name is the remaining evidence for Calls, otherwise the
        # Story Goals fallback rather than an unproven type.
        lowered = key.lower()
        return "Calls" if "call" in lowered or "alan" in lowered else "Story Goals"

    def record(key, kind=None):
        if not isinstance(key, str) or not key.strip():
            raise ValueError("Blank story goal key")
        if key not in records:
            message = clean(lang.get(key, lang.get("EncyDesc_" + key, "")))
            title = _concise_event_title(
                key,
                [lang.get("Log_" + key), lang.get("Ency_" + key)],
                message,
            )
            records[key] = dict(
                id=key,
                title=title,
                category=category_for(key, kind),
                message=message,
                trigger="",
                reason="",
                conditions=[],
                effects=[],
                source="",
                reason_inferred=False,
                routes=[],
            )
            if kind in KINDS:
                records[key]["goal_type"] = kind
            if key in placeholder_keys:
                # Internal metadata only: no "(Placeholder)" is
                # appended to the title and no tag/filter/bucket
                # reads this flag. The message stays empty: an
                # invented "No message text." must not pose as
                # the event's message; the UI shows an empty state.
                records[key]["placeholder"] = True
                records[key]["message"] = ""
        elif kind in KINDS and "goal_type" not in records[key]:
            # A later serialized goal proves the type of a record
            # first created from the catalogue or a reference.
            records[key]["goal_type"] = kind
            records[key]["category"] = category_for(key, kind)
        return records[key]

    pda_node = parse(current_pda["text"])
    for log in pda_node.child("log").array():
        key = log.get("key", "")
        if not key:
            continue
        if PLACEHOLDER_KEY.search(key) and not clean(
            lang.get(key, lang.get("EncyDesc_" + key, ""))
        ):
            # Held back for now. If a goal table, unlock table,
            # precondition or serialized dump reference creates it
            # later, record() publishes it with placeholder metadata only.
            placeholder_keys.add(key)
            continue
        record(key)

    def serialized_placeholder_references():
        """Publish placeholders referenced by dumps already in the import.

        Scans the current-story MonoBehaviour dumps for StoryGoal
        trigger fields and custom-goal string fields naming a
        held-back placeholder. Listener fields do not count. PDA and
        goal-table components are excluded because their references
        are handled with real routes below. Targeted story prefab bundles are dumped into
        prefab-scan by the importer and scanned here; see
        docs/TARGETED_RULES.md.
        """
        scan_rows = list(rows)
        prefab_scan = dump / "prefab-scan"
        if prefab_scan.is_dir():
            for path in sorted(prefab_scan.rglob("*.txt")):
                scan_rows.append(
                    {
                        "name": re.split(r"\s*@|_#", path.stem)[0],
                        "text": path.read_text(encoding="utf-8-sig"),
                        "ident": path.parent.name,
                    }
                )
        for row in scan_rows:
            component = row["name"]
            if component.startswith("PDAData") or component.endswith(
                ("GoalData", "GoalData2", "GoalTracker", "OnGoalUnlockData")
            ):
                continue
            references = []
            lines = row["text"].splitlines()
            for index, line in enumerate(lines):
                block = re.match(r"^(\t*)StoryGoal (\w+)\s*$", line)
                if block and not block[2].startswith(LISTENER_FIELD_PREFIXES):
                    indent = len(block[1])
                    values = {}
                    for child in lines[index + 1 :]:
                        child_indent = len(child) - len(child.lstrip("\t"))
                        if child.strip() and child_indent <= indent:
                            break
                        match = re.match(
                            r"^\t+(string|SInt32|int) (key|goalType) = (.+?)\s*$",
                            child,
                        )
                        if match and match[2] not in values:
                            values[match[2]] = match[3]
                    if "key" in values:
                        try:
                            references.append(
                                (
                                    json.loads(values["key"]),
                                    block[2],
                                    int(values["goalType"])
                                    if "goalType" in values
                                    else None,
                                )
                            )
                        except ValueError:
                            pass
                if component == "StoryHandTarget":
                    hand = re.match(r'^\t+string key = ("(?:\\.|[^"\\])*")\s*$', line)
                    if hand:
                        references.append((json.loads(hand[1]), "key", None))
                custom = re.match(
                    r'^\t+string (\w*[Cc]ustomGoal\w*) = ("(?:\\.|[^"\\])*")\s*$',
                    line,
                )
                if custom:
                    # Custom-goal strings carry no goalType; the
                    # type stays unknown rather than claiming PDA.
                    references.append((json.loads(custom[2]), custom[1], None))
            for key, field_name, kind in references:
                if not key.strip():
                    continue
                event = record(key, kind)
                condition = (
                    "Authored interaction: serialized "
                    + component
                    + " field "
                    + field_name
                    + " triggers this entry."
                )
                if condition not in event["conditions"]:
                    event["conditions"].append(condition)
                event["trigger"] = (
                    "Current story data; alternative routes are "
                    "evaluated separately."
                )
                effect = (
                    {
                        0: "Add PDA log entry ",
                        1: "Queue radio entry ",
                        2: "Add encyclopedia entry ",
                        4: "Trigger contact call ",
                    }.get(kind, "Complete story goal ")
                    + key
                    + "."
                )
                if effect not in event["effects"]:
                    event["effects"].append(effect)
                event["source"] = component + " @" + str(row["ident"])

    serialized_placeholder_references()

    def keys(node):
        return [
            entry.value
            for entry in node.array()
            if isinstance(entry.value, str) and entry.value.strip()
        ]

    def add(goal, owner, condition, required=(), forbidden=(), **extra):
        key = goal.get("key", "")
        if not isinstance(key, str) or not key.strip():
            return
        kind = goal.get("goalType", 3)
        event = record(key, kind)
        guards = []
        for field, label in [
            ("checkPlayerSafety", "Player Safe"),
            ("checkInBase", "In a Base"),
            ("playMuted", "Playback Muted"),
            (
                "playNowOrNever",
                "Immediate Playback Only",
            ),
        ]:
            if goal.get(field, False):
                guards.append(label)
        if not goal.get("playInCreative", False):
            guards.append("Story Option Enabled")
        if extra.get("ordered_predecessors"):
            guards.append(
                "Earlier Ordered Goals Recorded"
            )
        required = list(
            dict.fromkeys(
                value
                for value in [*required, *keys(goal.child("preconditionGoals"))]
                if isinstance(value, str) and value.strip()
            )
        )
        # Self-preconditions are delayed self-execution, not a
        # prerequisite connection; never publish a self-loop.
        if key in required:
            required = [r for r in required if r != key]
            condition += (
                " This goal must also have been triggered directly; "
                "it then schedules this entry after the delay."
            )
        forbidden = [
            f for f in forbidden if isinstance(f, str) and f.strip() and f != key
        ]
        if extra.get("ordered_predecessors"):
            extra["ordered_predecessors"] = [
                predecessor
                for predecessor in extra["ordered_predecessors"]
                if isinstance(predecessor, str)
                and predecessor.strip()
                and predecessor != key
            ]
        delay = goal.get("delay", 0)
        route = dict(
            kind=extra.pop("route_kind", "condition"),
            required=required,
            forbidden=list(forbidden),
            condition=condition,
            delay_seconds=delay,
            guard="; ".join(guards),
            **extra,
        )
        event["routes"].append(route)
        text = condition
        if required:
            text += " Requires: " + ", ".join(required) + "."
        if forbidden:
            text += " Requires not completed: " + ", ".join(forbidden) + "."
        if guards:
            text += " Conditions: " + "; ".join(guards) + "."
        text += f" Then schedule after {delay:g} game-time seconds."
        event["conditions"].append(text)
        event["trigger"] = (
            "Current story data; alternative routes are evaluated separately."
        )
        event["source"] = owner["name"] + " @" + str(owner["ident"])
        effect = (
            {
                0: "Add PDA log entry ",
                1: "Queue radio entry ",
                2: "Add encyclopedia entry ",
                4: "Trigger contact call ",
            }.get(kind, "Complete story goal ")
            + key
            + "."
        )
        if effect not in event["effects"]:
            event["effects"].append(effect)

    def tracker_data(field, data_field="goalData"):
        tracker = resolve(manager, manager["node"].child(field))
        if not tracker:
            return None, None
        ref = tracker["node"].child(data_field)
        if not ref.kind:
            raise ValueError(
                "Missing tracker data pointer: " + field + "." + data_field
            )
        return tracker, resolve(tracker, ref)

    for field in (
        "biomeGoalTracker",
        "itemGoalTracker",
        "locationGoalTracker",
        "compoundGoalTracker",
    ):
        _, owner = tracker_data(field)
        if owner is None:
            continue
        goals = owner["node"].child("goals").array()
        coverage[field] = len(goals)
        for goal in goals:
            required = []
            if field == "biomeGoalTracker":
                biome = str(goal.get('biome', '')).strip()
                # The serialized biome is a name string, not a
                # numeric ID; camel-case splitting is the
                # resolution available without a biome table.
                label = (
                    "the "
                    + (
                        lambda words: words[:1].upper() + words[1:]
                    )(re.sub(r"(?<=[a-z0-9])(?=[A-Z])", " ", biome.replace("_", " ")))
                    + " biome"
                    if biome and not biome.isdigit()
                    else "biome ID " + biome
                    if biome
                    else "an unnamed biome"
                )
                condition = f"Enter {label}; remain for {goal.get('minStayDuration', 0):g} game-time seconds."
            elif field == "itemGoalTracker":
                tech = enum.get(goal.get("techType"), str(goal.get("techType")))
                action = (
                    "Pick up"
                    if goal.get("triggerCondition", 0) == 0
                    else "Unlock blueprint for"
                )
                condition = action + " " + lang.get(tech, tech) + "."
            elif field == "locationGoalTracker":
                xyz = [goal.child("position").get(axis, 0) for axis in "xyz"]
                condition = f"Enter within {goal.get('range', 0):g} m of {goal.get('location', '')} at ({xyz[0]:g}, {xyz[1]:g}, {xyz[2]:g}); remain for {goal.get('minStayDuration', 0):g} game-time seconds."
                if goal.get("ignorePlayerWhilePiloting", False):
                    condition += " Not while piloting."
            else:
                condition = "All prerequisite story goals completed."
            add(
                goal,
                owner,
                condition,
                required,
                route_kind=field.removesuffix("Tracker"),
            )

    _, owner = tracker_data("branchingGoalTracker")
    if owner:
        goals = owner["node"].child("goals").array()
        coverage["branchingGoalTracker"] = len(goals)
        for branch in goals:
            trigger, test = (
                branch.get("trigger", ""),
                branch.get("branchOnStoryGoal", ""),
            )
            for name, truth in [("triggerIfTrue", True), ("triggerIfFalse", False)]:
                required = [
                    k
                    for k in [trigger, test if truth else ""]
                    if isinstance(k, str) and k.strip()
                ]
                forbidden = (
                    [test]
                    if not truth and isinstance(test, str) and test.strip()
                    else []
                )
                add(
                    branch.child(name),
                    owner,
                    f"After {trigger}, choose the branch where {test} is {'completed' if truth else 'not completed'}.",
                    required,
                    forbidden,
                    route_kind="branch",
                    branch_test=test,
                    branch_value=truth,
                )

    ordered = resolve(manager, manager["node"].child("orderedGoalTracker"))
    if ordered:
        groups = ordered["node"].child("goalData").array()
        coverage["orderedGoalGroups"] = len(groups)
        for ref in groups:
            owner = resolve(ordered, ref)
            triggers = keys(owner["node"].child("triggerGoalKeys"))
            goals = owner["node"].child("goals").array()
            for index, goal in enumerate(goals):
                for trigger in triggers:
                    add(
                        goal,
                        owner,
                        "Ordered dialogue triggered by " + trigger + ".",
                        [trigger],
                        route_kind="ordered",
                        ordered_group=owner["name"],
                        ordered_index=index,
                        ordered_predecessors=[g.get("key", "") for g in goals[:index]],
                    )

    bounties = pda_node.child("precursorScanBounties").array()
    coverage["scanBounties"] = len(bounties)
    for bounty in bounties:
        key = bounty.get("storyGoal", "")
        if not isinstance(key, str) or not key.strip():
            continue
        event = record(key)
        threshold = bounty.get("threshold", 0)
        event["conditions"].append(
            f"Reach {threshold} qualifying precursor artifact scans in the current story."
        )
        event["routes"].append(
            dict(
                kind="scan-bounty",
                required=[],
                forbidden=[],
                scan_count=threshold,
                condition=event["conditions"][-1],
                delay_seconds=0,
                guard="Qualifying Scans Only",
            )
        )
        event["source"] = "Current PDAData.precursorScanBounties"
        event["effects"].append("Complete story goal " + key + ".")

    _, owner = tracker_data("onGoalUnlockTracker", "unlockData")
    if owner:
        unlocks = owner["node"].child("onGoalUnlocks").array()
        coverage["unlockGoals"] = len(unlocks)
        for unlock in unlocks:
            goal = unlock.get("goal", "")
            if not isinstance(goal, str) or not goal.strip():
                continue
            event = record(goal)
            for blueprint in unlock.child("blueprints").array():
                tech = enum.get(
                    blueprint.get("techType"), str(blueprint.get("techType"))
                )
                # Locked (0) reveals the blueprint as locked in
                # the PDA at zero fragment progress; Available (1)
                # grants it. Verified against decompiled Subnautica
                # Story.UnlockBlueprintData; the Below Zero enum has
                # not been inspected, so this mapping is unproven
                # for Below Zero. See docs/TARGETED_RULES.md.
                unlock_type = blueprint.get("unlockType")
                prefix = (
                    "Unlock blueprint: "
                    if unlock_type == 1
                    else "Reveal locked blueprint in PDA: "
                    if unlock_type == 0
                    else f"Blueprint unlock type {unlock_type}: "
                )
                effect = prefix + lang.get(tech, tech) + "."
                if effect not in event["effects"]:
                    event["effects"].append(effect)
                unlock_record = dict(
                    tech=tech, mode=blueprint.get("unlockType")
                )
                unlocks = event.setdefault("blueprint_unlocks", [])
                if unlock_record not in unlocks:
                    unlocks.append(unlock_record)
            for signal in unlock.child("signals").array():
                label = signal.get("targetDescription", "")
                if isinstance(label, str) and label.strip():
                    signal_name = lang.get(label, label)
                    event["effects"].append("Unlock signal: " + signal_name + ".")
                point = [signal.child("targetPosition").get(axis, 0) for axis in "xyz"]
                event.setdefault("signals", []).append(
                    dict(
                        name=signal_name, position=point, kind=signal.get("signalType")
                    )
                )
                add(
                    signal.child("onVisitGoal"),
                    owner,
                    "Visit unlocked signal " + signal_name + ".",
                    [unlock.get("goal", "")],
                    route_kind="signal-visit",
                    position=point,
                )
            for item in unlock.child("items").array():
                tech = enum.get(item.get("techType"), str(item.get("techType")))
                event["effects"].append(
                    f"Add {item.get('count', 0)} × {lang.get(tech, tech)} to inventory."
                )
            for achievement in unlock.child("achievements").array():
                event["effects"].append(
                    "Unlock achievement enum ID " + str(achievement.value) + "."
                )
            for entry in unlock.child("encyclopediaEntries").array():
                event["effects"].append(
                    "Add encyclopedia entry " + str(entry.value) + "."
                )
            for muted in unlock.child("muteStoryGoals").array():
                event["effects"].append(
                    "Mute future story goal " + str(muted.value) + "."
                )
            event["source"] = owner["name"] + " @" + str(owner["ident"])

    for event in records.values():
        delays = {route["delay_seconds"] for route in event["routes"]}
        if len(delays) == 1:
            event["delay_seconds"] = next(iter(delays))
        event["source"] = event["source"] or "Current PDADataV2.log"
    result = dict(
        schema_version=1,
        presentation_version=2,
        game_id="below-zero",
        story_version=2,
        provenance=dict(
            coverage=coverage,
            pda_sha256=hashlib.sha256(Path(pda).read_bytes()).hexdigest(),
            language_sha256=hashlib.sha256(Path(language).read_bytes()).hexdigest(),
        ),
        events=sorted(
            records.values(),
            key=lambda e: (e["category"], e["title"].casefold(), e["id"]),
        ),
    )
    ensure_dir(output, parents=True, exist_ok=True)
    (output / "events.json").write_text(
        json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game", type=Path)
    parser.add_argument("--stage-main", type=Path)
    parser.add_argument("--select-pda", type=Path)
    parser.add_argument("--events-dump", type=Path)
    parser.add_argument("--pda", type=Path)
    parser.add_argument("--language", type=Path)
    parser.add_argument("--tech-enum", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.stage_main:
        if not args.game:
            parser.error("--game is required with --stage-main")
        print(stage_main(args.game, args.stage_main))
    if args.select_pda:
        print(select_current_pda(args.select_pda))
    if args.events_dump:
        if not all([args.pda, args.language, args.tech_enum, args.output]):
            parser.error(
                "Event extraction requires --pda, --language, --tech-enum and --output"
            )
        result = extract_events(
            args.events_dump, args.pda, args.language, args.tech_enum, args.output
        )
        print(
            json.dumps(
                {
                    "events": len(result["events"]),
                    "coverage": result["provenance"]["coverage"],
                }
            )
        )


if __name__ == "__main__":
    main()
