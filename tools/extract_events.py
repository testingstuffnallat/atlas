#!/usr/bin/env python3
"""Build a spoiler event reference from selected-game serialized story data and code.

The input dumps and C# evidence are generated locally. No game code is executed,
no saves are read. Descriptions are localization text or generated from extracted fields.
"""

from import_status import status
import argparse, hashlib, json, re
from pathlib import Path
from event_text import (
    LISTENER_FIELD_PREFIXES,
    PLACEHOLDER_KEY,
    _concise_event_title,
    clean,
)
from extract_encyclopedia import jsonc
from fs_utils import ensure_dir

# Verified Story.GoalType order (decompiled enum, see
# tools/test_commands.py value domain): PDA, Radio, Encyclopedia,
# Story. Display labels keep the enum names, with Story shown as
# Story Goals so the bucket is not confused with story content in
# other buckets. Telepathy and World Events are not GoalTypes:
# they are honest fallback buckets (see record/world below).
KINDS = {0: "PDA", 1: "Radio", 2: "Encyclopedia", 3: "Story Goals"}


def biome_label(value):
    """Readable biome name from the serialized biome string.

    BiomeGoal.biome is a name string (e.g. safeShallows), not a
    numeric ID, and no localization table for it is handed to this
    extractor, so camel-case splitting is the resolution available;
    the raw value stays in Technical Details via the raw condition.
    A purely numeric value stays an ID rather than being dressed up.
    """
    value = str(value).strip()
    if not value or value.isdigit():
        return "biome ID " + value if value else "an unnamed biome"
    words = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", " ", value.replace("_", " "))
    return "the " + words[:1].upper() + words[1:] + " biome"

# Serialized placeholder references inside targeted story prefab
# bundles are dumped by the importer into prefab-scan and scanned;
# references outside that targeted scan stay hidden, stated in the
# output limitations (see event_text.PLACEHOLDER_KEY).
# Component fields whose name looks like a trigger but whose code
# only observes the goal (NotifyGoalComplete comparison or an
# IsGoalComplete check, never Trigger). Verified against decompiled
# Subnautica 26 December 2026; see docs/TARGETED_RULES.md. The same
# field name on another component can be a real trigger
# (EnzymeBall.onPlayerCuredGoal both listens and triggers), so the
# override is per component, never per field name alone.
LISTENER_FIELD_OVERRIDES = {
    ("PrecursorDisableGunTerminal", "onPlayerCuredGoal"),
    ("PrecursorDisableGunTerminal", "gunDeactivate"),
    ("PrecursorGunCentralColumn", "disableGun"),
}


def field(text, name, kind="string", default=None):
    pattern = r"^\s*" + re.escape(kind) + " " + re.escape(name) + r" = (.*)$"
    match = re.search(pattern, text, re.M)
    if not match:
        if default is not None:
            return default
        raise ValueError("Missing event field " + name)
    value = match[1].strip()
    return (
        json.loads(value)
        if kind == "string"
        else float(value)
        if kind == "float"
        else int(value)
    )


def blocks(text, kind):
    text = text.replace("\r\n", "\n")
    section = re.search(
        r"^\t" + re.escape(kind) + r"\[\] \w+\n(.*?)(?=^\t[^\t]|\Z)", text, re.M | re.S
    )
    if not section:
        raise ValueError("Missing " + kind + " array")
    expected = field(section[1], "size", "int")
    result = re.findall(
        r"^\t{3}\[\d+\]\n\t{3}"
        + re.escape(kind)
        + r" data\n(.*?)(?=^\t{3}\[\d+\]\n|\Z)",
        section[1],
        re.M | re.S,
    )
    if len(result) != expected:
        raise ValueError(f"Incomplete {kind} array: {len(result)}/{expected}")
    return result


# Retain evidence from game code separately from serialized goal fields when describing triggers.
def runtime_facts(text):
    """Expose actual expressions from local code, without hand-written event narratives.

    Keep complete statements whose values determine story timing, damage, callbacks
    or audiovisual playback. A changed game constant therefore changes the output.
    """
    facts = []
    for line in text.splitlines():
        line = line.strip()
        if re.match(r"(?:private|public) const (?:float|int|string) \w+ = ", line) or (
            line.endswith(";")
            and re.search(
                r"(?:timeToStart|countdownStartingTime|Random\.Range|RadiusDamage|\.Trigger\(|StartEvent\(|PlayFMODAsset\(|OnGoalComplete\(|Invoke\(|PlayTelepathy\()",
                line,
            )
        ):
            if line not in facts:
                facts.append(line)
    return facts


def extract(dump, pda, language, tech_enum, code, output):
    lang = jsonc(language)
    tech = {
        int(v): n
        for n, v in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)", tech_enum.read_text(encoding="utf-8-sig"), re.M
        )
    }

    def item(n):
        return lang.get(tech.get(n, ""), tech.get(n, f"TechType {n}"))

    def title(key, message):
        return _concise_event_title(
            key,
            [lang.get("Log_" + key), lang.get("Ency_" + key)],
            message,
        )

    records = {}
    sources = {}
    trigger_counts = {}
    placeholder_keys = set()

    def category_for(key, kind):
        # Telepathy is a fallback bucket, not a GoalType: Sea
        # Emperor contacts are PDA-type goals in the tables, so
        # the key name is the only evidence separating them from
        # ordinary PDA logs. Flagged as heuristic in the report.
        if re.search("Emperor|Telepath", key, re.I):
            return "Telepathy"
        if kind in KINDS:
            return KINDS[kind]
        # No serialized goalType recovered for this key yet. A
        # Radio-prefixed key is the remaining name evidence;
        # anything else falls back to Story Goals rather than
        # claiming a PDA/Radio/Encyclopedia type it may not have.
        return "Radio" if key.startswith("Radio") else "Story Goals"

    def record(key, kind=None):
        if not isinstance(key, str) or not key.strip():
            raise ValueError("Blank story goal key")
        if key not in records:
            message = clean(lang.get(key, lang.get("EncyDesc_" + key, "")))
            records[key] = dict(
                id=key,
                title=title(key, message),
                category=category_for(key, kind),
                message=message,
                trigger="",
                reason="",
                conditions=[],
                effects=[],
                source="",
                reason_inferred=False,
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
        elif kind in KINDS:
            # A later serialized reference proves the type of a
            # record first created from the PDA catalogue or as a
            # prerequisite. The first proven type wins on conflict
            # (the same key can be scheduled by several tables);
            # Telepathy stays, as it refines the PDA type.
            existing = records[key]
            if "goal_type" not in existing:
                existing["goal_type"] = kind
                if existing["category"] != "Telepathy":
                    existing["category"] = category_for(key, kind)
        return records[key]

    def add(key, kind, condition, delay, source, required=(), guard=""):
        if not isinstance(key, str) or not key.strip():
            return
        required = [value for value in required if isinstance(value, str) and value.strip()]
        r = record(key, kind)
        r["conditions"].append(
            condition + f" Then schedule after {delay:g} game-time seconds."
        )
        r.setdefault("routes", []).append(
            dict(
                required=list(required),
                condition=condition,
                delay_seconds=delay,
                guard=guard,
            )
        )
        r.setdefault("_delays", []).append(delay)
        sources.setdefault(key, set()).add(source)
        trigger_counts[source] = trigger_counts.get(source, 0) + 1
        if kind == 1:
            effect = "Radio goal: " + key + ". Playback goal: OnPlay" + key + "."
        elif kind == 0:
            effect = "Add the PDA log entry " + key + "."
        elif kind == 2:
            effect = "Add encyclopedia entry " + key + "."
        else:
            effect = "Complete story goal " + key + "."
        if effect not in r["effects"]:
            r["effects"].append(effect)

    def dump_file(name):
        # The main dump is shared with planning and uses assetName_pathID
        # naming ("BiomeGoalData @123.txt"); older dumps used "Name.txt".
        direct = dump / (name + ".txt")
        if direct.is_file():
            return direct
        candidates = sorted(dump.glob(name + " @*.txt"))
        if len(candidates) != 1:
            raise ValueError(
                f"Expected one {name} dump in {dump}; found {len(candidates)}"
            )
        return candidates[0]

    if not pda.is_file():
        pda = dump_file("PDAData")
    ptext = pda.read_text(encoding="utf-8-sig").replace("\r\n", "\n")
    logsection = ptext.split("List`1 log", 1)[1].split("\n\tList`1 ", 1)[0]
    keys = re.findall(r'^\t{4}string key = ("(?:\\.|[^"\\])*")', logsection, re.M)
    if len(keys) != field(logsection, "size", "int"):
        raise ValueError("Incomplete PDA log array")
    for key in keys:
        key = json.loads(key)
        if not key.strip():
            continue
        if PLACEHOLDER_KEY.search(key) and not clean(
            lang.get(key, lang.get("EncyDesc_" + key, ""))
        ):
            # Held back for now. If a goal table, unlock table,
            # precondition or serialized dump reference creates it
            # later, record() publishes it with placeholder metadata only.
            placeholder_keys.add(key)
            continue
        # Catalogue presence alone does not prove GoalType: radio
        # transcripts are also PDA log entries. Leave the type
        # unknown until a serialized goal proves it; the fallback
        # label applies meanwhile.
        record(key)

    def serialized_story_goal_references():
        """Publish authored triggers referenced by dumps already in the import.

        Scans the MonoBehaviour dumps handed to this extractor for
        serialized StoryGoal fields. Each field carries its own
        key, goalType and delay, and the effect follows the type:
        PDA log, radio message, encyclopedia entry or plain story
        goal. Listener fields do not count. Custom-goal string
        fields do not count either: they complete tutorial goals
        through GoalManager, a separate system from StoryGoal, and
        never add a PDA, radio or encyclopedia entry. The goal
        tables, unlock table and Sunbeam handler are excluded
        because their references are handled with real routes below.
        Targeted story prefab bundles and scene components carrying
        StoryGoal fields are dumped by the importer and scanned
        here; see docs/TARGETED_RULES.md.
        """
        handled = (
            "PDAData",
            "BiomeGoalData",
            "ItemGoalData",
            "LocationGoalData",
            "CompoundGoalData",
            "OnGoalUnlockData",
            "StoryGoalCustomEventHandler",
        )
        for path in sorted(dump.rglob("*.txt")):
            component = re.split(r"\s*@|_#", path.stem)[0]
            if component in handled:
                continue
            text = path.read_text(encoding="utf-8-sig").replace("\r\n", "\n")
            references = []
            lines = text.splitlines()
            for index, line in enumerate(lines):
                block = re.match(r"^(\t*)StoryGoal (\w+)\s*$", line)
                if not block:
                    continue
                field_name = block[2]
                if field_name.startswith(LISTENER_FIELD_PREFIXES) or (
                    component,
                    field_name,
                ) in LISTENER_FIELD_OVERRIDES:
                    continue
                indent = len(block[1])
                values = {}
                for child in lines[index + 1 :]:
                    child_indent = len(child) - len(child.lstrip("\t"))
                    if child.strip() and child_indent <= indent:
                        break
                    match = re.match(
                        r"^\t+(string|SInt32|int|float) (key|goalType|delay) = (.+?)\s*$",
                        child,
                    )
                    if match and match[2] not in values:
                        values[match[2]] = match[3]
                if "key" not in values:
                    continue
                try:
                    key = json.loads(values["key"])
                    goal_type = int(values.get("goalType", "3"))
                    delay = float(values.get("delay", "0"))
                except ValueError:
                    continue
                references.append((key, field_name, goal_type, delay))
            for key, field_name, goal_type, delay in references:
                # Serialized StoryGoal fields are often present but unset,
                # especially on data boxes. An empty key is no goal at all,
                # not an event with a blank identity.
                if not isinstance(key, str) or not key.strip():
                    continue
                event = record(key, goal_type if goal_type in KINDS else None)
                condition = (
                    "Authored interaction: serialized "
                    + component
                    + " field "
                    + field_name
                    + " in "
                    + path.parent.name
                    + " triggers this entry."
                )
                if delay:
                    condition += (
                        f" Then schedule after {delay:g} game-time seconds."
                    )
                if condition not in event["conditions"]:
                    event["conditions"].append(condition)
                    event.setdefault("routes", []).append(
                        dict(
                            required=[],
                            condition=condition,
                            delay_seconds=delay,
                            guard="",
                        )
                    )
                if goal_type == 1:
                    effect = (
                        "Radio goal: " + key + ". Playback goal: OnPlay" + key + "."
                    )
                elif goal_type == 0:
                    effect = "Add the PDA log entry " + key + "."
                elif goal_type == 2:
                    effect = "Add encyclopedia entry " + key + "."
                elif goal_type == 3:
                    effect = "Complete story goal " + key + "."
                else:
                    effect = f"Story goal type {goal_type}: {key}."
                if effect not in event["effects"]:
                    event["effects"].append(effect)
                sources.setdefault(key, set()).add(path.name)

    serialized_story_goal_references()
    for name, kind in [
        ("BiomeGoalData", "BiomeGoal"),
        ("ItemGoalData", "ItemGoal"),
        ("LocationGoalData", "LocationGoal"),
        ("CompoundGoalData", "CompoundGoal"),
    ]:
        path = dump_file(name)
        for block in blocks(path.read_text(encoding="utf-8-sig"), kind):
            key = field(block, "key")
            if not key.strip():
                continue
            goaltype = field(block, "goalType", "SInt32")
            delay = field(block, "delay", "float")
            required = []
            if kind == "BiomeGoal":
                condition = f"Enter {biome_label(field(block, 'biome'))}; remain there for at least {field(block, 'minStayDuration', 'float'):g} game-time seconds."
            elif kind == "ItemGoal":
                condition = f"Add {item(field(block, 'techType', 'SInt32'))} to inventory/equipment, or construct that TechType."
            elif kind == "LocationGoal":
                xyz = [field(block, a, "float") for a in "xyz"]
                # The location string is a maintenance label with
                # no gameplay function; it can be empty.
                place = field(block, "location").strip()
                condition = f"Enter within {field(block, 'range', 'float'):g} m of {place + ' ' if place else ''}({xyz[0]:g}, {xyz[1]:g}, {xyz[2]:g}); remain for {field(block, 'minStayDuration', 'float'):g} game-time seconds."
            else:
                required = [
                    value
                    for value in (
                        json.loads(v)
                        for v in re.findall(
                            r'^\s*string data = ("(?:\\.|[^"\\])*")', block, re.M
                        )
                    )
                    if value.strip()
                ]
                # A compound goal listing itself as a precondition
                # is delayed self-execution: completing the goal
                # (e.g. using a data terminal) schedules its own
                # PDA/encyclopedia execution after the delay. It is
                # not a prerequisite connection to another event, so
                # do not publish a self-loop route.
                self_precondition = key in required
                required = [r for r in required if r != key]
                if self_precondition and not required:
                    condition = (
                        "Triggered directly outside the global story "
                        "tables; its compound goal then schedules this "
                        "entry after the delay."
                    )
                elif self_precondition:
                    condition = (
                        "All prerequisite story goals completed: "
                        + ", ".join(required)
                        + ". This goal must also have been triggered "
                        "directly; its compound goal schedules this "
                        "entry after the delay."
                    )
                else:
                    condition = (
                        "All prerequisite story goals completed: "
                        + ", ".join(required)
                        + "."
                    )
                for prerequisite in required:
                    record(prerequisite)["effects"].append(
                        "Can satisfy a prerequisite for " + key + "."
                    )
            add(key, goaltype, condition, delay, name + ".txt", required)
    custom = dump_file("StoryGoalCustomEventHandler").read_text(encoding="utf-8-sig")
    for name, condition in [
        ("sunbeamDestroyEventInRange", "sunbeamDestroyEventInRange"),
        ("sunbeamDestroyEventOutOfRange", "sunbeamDestroyEventOutOfRange"),
    ]:
        section = re.search(
            r"^\tStoryGoal " + name + r"\n(.*?)(?=^\t[^\t]|\Z)", custom, re.M | re.S
        )
        if not section:
            raise ValueError("Missing Sunbeam handler branch " + name)
        block = section[1]
        add(
            field(block, "key"),
            field(block, "goalType", "SInt32"),
            "All prerequisite story goals completed: SunbeamCheckPlayerRange.",
            field(block, "delay", "float"),
            "StoryGoalCustomEventHandler.txt",
            ["SunbeamCheckPlayerRange"],
            "At Landing Site"
            if name.endswith("InRange")
            else "Away From Landing Site",
        )
    for block in blocks(custom, "SunbeamGoal"):
        key = field(block, "key")
        trigger = field(block, "trigger")
        if not key.strip() or not trigger.strip():
            continue
        add(
            key,
            field(block, "goalType", "SInt32"),
            "All prerequisite story goals completed: " + trigger + ".",
            field(block, "delay", "float"),
            "StoryGoalCustomEventHandler.txt",
            [trigger],
            "Precursor Weapon Active",
        )
    for block in blocks(
        dump_file("OnGoalUnlockData").read_text(encoding="utf-8-sig"), "OnGoalUnlock"
    ):
        key = field(block, "goal")
        if not key.strip():
            continue
        r = record(key)
        sources.setdefault(key, set()).add("OnGoalUnlockData.txt")
        for data in re.findall(
            r"UnlockBlueprintData data\n(.*?)(?=\n\t{4,6}[^\t]|\Z)", block, re.S
        ):
            n = field(data, "techType", "SInt32")
            unlock = field(data, "unlockType", "SInt32")
            # UnlockBlueprintData.UnlockType (decompiled
            # Story.UnlockBlueprintData): Locked (0) adds a partial
            # scanner entry at zero progress, revealing the blueprint
            # as locked in the PDA; it grants neither the blueprint
            # nor fragment progress. Available (1) calls
            # KnownTech.Add, granting the blueprint itself.
            effect = (
                "Unlock blueprint: "
                if unlock == 1
                else "Reveal locked blueprint in PDA: "
                if unlock == 0
                else f"Blueprint unlock type {unlock}: "
            ) + item(n) + "."
            if effect not in r["effects"]:
                r["effects"].append(effect)
            if tech.get(n):
                unlock_record = dict(tech=tech[n], mode=unlock)
                unlocks = r.setdefault("blueprint_unlocks", [])
                if unlock_record not in unlocks:
                    unlocks.append(unlock_record)
        for data in re.findall(
            r"UnlockItemData data\n(.*?)(?=\n\t{4,6}[^\t]|\Z)", block, re.S
        ):
            effect = f"Add {field(data, 'count', 'SInt32')} × {item(field(data, 'techType', 'SInt32'))} to inventory."
            if effect not in r["effects"]:
                r["effects"].append(effect)
        # Signals carry their target position as well as the
        # description key; the position is where the transmission
        # origin marker is placed, so keep it structured like the
        # Below Zero extractor does instead of dropping it.
        for data in re.findall(
            r"UnlockSignalData data\n(.*?)(?=\n\t{4,6}[^\t]|\Z)", block, re.S
        ):
            label = field(data, "targetDescription", default="")
            name = lang.get(label, label)
            position = [
                field(data, axis, "float", default=0.0) for axis in "xyz"
            ]
            if label.strip():
                effect = "Unlock signal: " + name + "."
                if effect not in r["effects"]:
                    r["effects"].append(effect)
            signal = dict(name=name, position=position)
            signals = r.setdefault("signals", [])
            if signal not in signals:
                signals.append(signal)
        for data in re.findall(r"\b(?:SInt32|int) data = (\d+)", block):
            effect = "Unlock achievement enum ID " + data + "."
            if effect not in r["effects"]:
                r["effects"].append(effect)
        condition = "Story goal completed: " + key + "."
        if condition not in r["conditions"]:
            r["conditions"].append(condition)

    # Local C# evidence is presented verbatim for runtime-dependent world events.
    def source_file(name):
        candidates = [code / (name + ".cs"), code / ("hazards-" + name + ".cs")]
        for p in candidates:
            if p.is_file():
                return p
        raise ValueError("Missing locally decompiled event evidence: " + name)

    def world(key, name, typename):
        # World Events is a fallback bucket for authored runtime
        # events with no StoryGoal of their own. Only events the
        # decompiled handler actually drives belong here: the
        # radio queue/playback mechanism and the Sea Emperor
        # dialogue (already published as Telepathy goals) are not
        # world events and are no longer synthesized as such.
        text = source_file(typename).read_text(encoding="utf-8-sig")
        r = record(key)
        r.update(title=name, category="World Events", source=typename + ".cs", code=text)
        r["effects"].extend(runtime_facts(text))

    world("world:aurora-explosion", "Aurora Explosion", "CrashedShipExploder")
    world(
        "world:sunbeam-countdown",
        "Sunbeam Arrival and Destruction",
        "StoryGoalCustomEventHandler",
    )
    world("world:radiation-repair", "Aurora Radiation Repair", "LeakingRadiation")
    handler = source_file("StoryGoalCustomEventHandler").read_text(encoding="utf-8-sig")
    for branch in re.finditer(
        r'(?:else )?if \(string.Equals\(key, "([^"]+)", StringComparison.OrdinalIgnoreCase\)\)\s*\{(.*?)(?=\n\t\t(?:else |if )|\n\t\})',
        handler,
        re.S,
    ):
        key, body = branch.groups()
        r = record(key)
        amount = re.search(r"IncreaseInfectedAmount\(([\d.]+)f\)", body)
        if amount:
            r["effects"].append(
                "Call InfectedMixin.IncreaseInfectedAmount with " + amount[1] + "."
            )
        if "RemoveInfection()" in body:
            r["effects"].append(
                "Remove the player infection (InfectedMixin.RemoveInfection)."
            )
        sick = re.search(r'Invoke\("TriggerSickAnim", ([\d.]+)f\)', body)
        if sick:
            r["effects"].append(
                "Trigger the infection-reveal animation after "
                + sick[1]
                + " Unity-time seconds."
            )
        telepathy = re.search(
            r"PlayTelepathy\(([\d.]+)f, showModel: (true|false)\)", body
        )
        if telepathy:
            r["effects"].append(
                "Play telepathy visual sequence for "
                + telepathy[1]
                + " Unity-time seconds; emperor model "
                + ("shown" if telepathy[2] == "true" else "hidden")
                + "."
            )
        if amount or telepathy or sick or "RemoveInfection()" in body:
            r["code"] = (
                "StoryGoalCustomEventHandler.NotifyGoalComplete branch: "
                + key
                + "\n"
                + body.strip()
            )
            sources.setdefault(key, set()).add("StoryGoalCustomEventHandler.cs")
    # These links are conditional on the actual handler implementation, rather than
    # an assumed narrative ordering or event name similarity.
    if "countdownActive = true;" in handler and "OnPlayRadioSunbeam4" in handler:
        r = records["world:sunbeam-countdown"]
        r["conditions"].append(
            "All prerequisite story goals completed: OnPlayRadioSunbeam4."
        )
        r["routes"] = [
            dict(
                required=["OnPlayRadioSunbeam4"],
                condition="Listen to the final Sunbeam radio call.",
                delay_seconds=0,
                guard="",
            )
        ]
    if (
        "sunbeamCancel.delay = sunbeamGoal.delay;" in handler
        and "if (!gunDisabled)" in handler
    ):
        cancel = re.search(
            r"^\tStoryGoal sunbeamCancel\n(.*?)(?=^\t[^\t]|\Z)", custom, re.M | re.S
        )
        if cancel:
            cancel_key = field(cancel[1], "key")
            for block in blocks(custom, "SunbeamGoal"):
                trigger = field(block, "trigger")
                add(
                    cancel_key,
                    field(cancel[1], "goalType", "SInt32"),
                    "All prerequisite story goals completed: " + trigger + ".",
                    field(block, "delay", "float"),
                    "StoryGoalCustomEventHandler.cs",
                    [trigger],
                    "Precursor Weapon Disabled",
                )
    # Disabling the Precursor weapon is handler-driven: the terminal
    # component only observes the same key, so the serialized scan
    # above deliberately does not publish it as a terminal trigger.
    if "gunDeactivate.Trigger();" in handler:
        section = re.search(
            r"^\tStoryGoal gunDeactivate\n(.*?)(?=^\t[^\t]|\Z)",
            custom,
            re.M | re.S,
        )
        if section and field(section[1], "key").strip():
            add(
                field(section[1], "key"),
                field(section[1], "goalType", "SInt32"),
                "Use the Precursor weapon terminal after curing the infection.",
                field(section[1], "delay", "float"),
                "StoryGoalCustomEventHandler.cs",
                [],
                "Infection Cured",
            )
    # Completing the disable-gun goal while the final Sunbeam
    # message is still queued removes it from the radio queue and
    # schedules the cancellation message at its serialized delay,
    # separate from the per-trigger cancellation routes above.
    if (
        "pendingRadioMessages" in handler
        and '"RadioSunbeam4"' in handler
        and "sunbeamCancel.Trigger();" in handler
    ):
        cancel = re.search(
            r"^\tStoryGoal sunbeamCancel\n(.*?)(?=^\t[^\t]|\Z)",
            custom,
            re.M | re.S,
        )
        gun = re.search(
            r"^\tStoryGoal gunDeactivate\n(.*?)(?=^\t[^\t]|\Z)",
            custom,
            re.M | re.S,
        )
        if cancel and gun and field(gun[1], "key").strip():
            add(
                field(cancel[1], "key"),
                field(cancel[1], "goalType", "SInt32"),
                "All prerequisite story goals completed: "
                + field(gun[1], "key")
                + ".",
                field(cancel[1], "delay", "float"),
                "StoryGoalCustomEventHandler.cs",
                [field(gun[1], "key")],
                "Final Sunbeam Message Pending",
            )
    # Playback is a real state transition. Register every radio message's playback
    # node, including messages not referenced by a global compound goal.
    manager = source_file("Story.StoryGoalManager").read_text(encoding="utf-8-sig")
    if 'OnGoalComplete("OnPlay" + entryData.key)' in manager:
        for key, r in list(records.items()):
            if r["category"] == "Radio":
                played = record("OnPlay" + key)
                route = dict(
                    required=[key],
                    condition="Listen to radio message " + key + ".",
                    delay_seconds=0,
                    guard="At a Radio",
                )
                routes = played.setdefault("routes", [])
                if route not in routes:
                    routes.append(route)
    landing = [field(custom, a, "float") for a in "xyz"]
    records["world:sunbeam-countdown"]["effects"].append(
        f"Landing site: ({landing[0]:g}, {landing[1]:g}, {landing[2]:g}); radius {field(custom, 'landingSiteRadius', 'float'):g} m."
    )
    for key, r in records.items():
        if key.startswith("OnPlay") and key[6:] in records:
            condition = "Listen to radio message " + key[6:] + "."
            if condition not in r["conditions"]:
                r["conditions"].insert(0, condition)
            sources.setdefault(key, set()).add("Story.StoryGoalManager.cs")
        if key in sources:
            r["source"] = "; ".join(sorted(sources[key]))
        if r["conditions"]:
            r["trigger"] = r["trigger"] or (
                "Alternative routes (any one can schedule this goal):"
                if len(r.get("_delays", [])) > 1
                else "Serialized story condition:"
            )

        delays = r.pop("_delays", [])
        if delays and len(set(delays)) == 1:
            r["delay_seconds"] = delays[0]
        r["effects"] = list(dict.fromkeys(r["effects"]))
        r["source"] = r["source"] or "PDAData.txt / selected English localization"
    status("Assembling event conditions and playback links", 0.85)
    result = dict(
        schema_version=1,
        presentation_version=3,
        coverage="Local PDA log catalogue, global biome/item/location/compound story goals, goal unlocks, Sunbeam handler, and authored runtime world events.",
        limitations=[
            "Spoilers: includes late-game dialogue and events.",
            "Reference data only: no save-state tracking or live countdown prediction.",
            "Alternate trigger routes are OR; prerequisites within a compound route are AND. Delays use DayNightCycle game-time seconds unless explicitly identified as Unity Invoke time.",
            "Some PDA entries are triggered by scene/prefab/animation code outside the global tables. Unresolved initiating conditions are labelled explicitly.",
            "Empty test, deprecated, unused or obsolete PDA catalogue placeholders are published only when story data in this import references them, including the targeted story prefab scan. A placeholder referenced only outside that scan stays hidden.",
            "Transcripts are the selected game installation’s English text. Subtitle timing tags are removed.",
        ],
        provenance=dict(
            language_sha256=hashlib.sha256(language.read_bytes()).hexdigest(),
            pda_sha256=hashlib.sha256(pda.read_bytes()).hexdigest(),
            trigger_counts=trigger_counts,
        ),
        events=sorted(
            records.values(),
            key=lambda r: (r["category"], r["title"].casefold(), r["id"]),
        ),
    )
    status("Writing event entries", 0.95)
    ensure_dir(output, parents=True, exist_ok=True)
    (output / "events.json").write_text(
        json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for flag in ["dump", "pda", "language", "tech-enum", "code", "output"]:
        p.add_argument("--" + flag, type=Path, required=True)
    a = p.parse_args()
    r = extract(a.dump, a.pda, a.language, a.tech_enum, a.code, a.output)
    print(
        json.dumps(
            dict(
                events=len(r["events"]),
                categories=sorted({e["category"] for e in r["events"]}),
            )
        )
    )


if __name__ == "__main__":
    main()
