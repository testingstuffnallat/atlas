#!/usr/bin/env python3
"""Audit whether story goals have any trigger evidence in a game install.

Standalone terminal tool, separate from the Atlas GUI. It uses the same
local extraction helpers Atlas already downloads (AssetStudioModCLI for
serialized MonoBehaviour dumps, SchemaProbe for decompiling selected
story types) and writes a small zip of goal keys and evidence kinds.

It answers one question: for every goal key defined in the PDA catalogue
and the global goal tables, is there evidence anything can trigger it?

Evidence collected, per goal key:
  - pda-definition: a PDA catalogue entry. This alone does not show how
    the entry is unlocked; scanning, known tech and code commonly do it.
  - goal-table-definition: a global biome/item/location/compound/
    branching/ordered goal-table entry, which is also trigger evidence.
  - serialized trigger: a goal-typed string field (goal, triggerGoal,
    storyGoal, ...) or a StoryGoal held in a trigger
    field in any MonoBehaviour dump from any bundle/scene
  - serialized listener: fields that only react to a goal
    (disableOnGoal, branchOnStoryGoal, listenForGoal, prerequisiteGoal,
    OnGoalUnlock), including StoryGoal objects held in listener fields.
    Branching triggerIfTrue/triggerIfFalse StoryGoals are triggers: the
    branch test is branchOnStoryGoal, and the selected branch schedules
    its StoryGoal.
  - required-by: compound/ordered/branching preconditions naming it,
    including a branching entry's trigger and an ordered group's
    triggerGoalKeys
  - code literal: the key as a string literal in decompiled story types,
    plus a raw UTF-16 literal count in Assembly-CSharp.dll

A goal with no trigger evidence is never reported as proven deprecated:
code can build keys dynamically, PDA entries can be unlocked by scanning
or known tech, and incomplete bundle or code coverage makes verdicts
provisional. The summary states both kinds of coverage separately.

Output contains goal keys, component/type names, field names and bundle
file names only. No game files, dialogue text, serialized values beyond
goal keys, or decompiled source are included.
"""
import argparse
import collections
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

# Field names that schedule/complete a goal when serialized on a
# component. Matching is by exact field name; the generic fallback below
# records any other *goal* string field as unclassified evidence rather
# than guessing its direction.
TRIGGER_FIELDS = {
    "goal",
    "triggerGoal",
    "storyGoal",
    "onExamineStoryGoal",
    "triggerKey",
    "goalKey",
    "storyGoalKey",
    "onVisitGoal",
    "completeGoal",
    "scheduleGoal",
}
LISTENER_FIELDS = {
    "disableOnGoal",
    "branchOnStoryGoal",
    "prerequisiteGoal",
}
# Branch outcomes schedule their StoryGoal once the branch test
# (branchOnStoryGoal) has been evaluated; they are not listeners.
TRIGGER_STORY_GOAL_FIELDS = {"triggerIfTrue", "triggerIfFalse"}
# Explicit field-name direction rules. Serialized dumps do not carry the
# code that consumes a field, so direction is inferred from the field
# name and component semantics; anything not matching a rule stays
# unclassified rather than being guessed. Custom-goal string fields
# (customGoal, customGoalText, enterCustomGoalText, ...) belong to the
# separate tutorial GoalManager system, not Story goals: they never
# complete a Story goal, so they stay unclassified evidence rather
# than trigger evidence for a same-named story key. Below Zero's
# custom-goal semantics are unproven.
LISTENER_FIELD = re.compile(
    r"^(disableOn|branchOn|listenFor|prerequisite)", re.I
)
TRIGGER_FIELD = re.compile(
    r"(GoalOnEnter|onUseGoal|"
    r"^triggerOn[A-Z]|^storyGoalOnOpen$|"
    r"^(complete|schedule|trigger|story)?Goal(Key|Text)?$)",
    re.I,
)
# StoryGoal parents whose names describe the action that schedules them
# rather than ending in "Goal".
TRIGGER_STORY_GOAL_PARENTS = {
    "gunDeactivate",
    "sunbeamCancel",
    "sunbeamDestroyEventInRange",
    "sunbeamDestroyEventOutOfRange",
}
GOAL_KEY_LIKE = re.compile(r"[A-Za-z_]")


# Component fields whose names look like triggers but whose code
# only compares against the key or checks completion; the actual
# trigger lives elsewhere. Verified against decompiled Subnautica
# code; Below Zero equivalents are unproven.
LISTENER_FIELD_OVERRIDES = {
    ("PrecursorDisableGunTerminal", "onPlayerCuredGoal"),
    ("PrecursorDisableGunTerminal", "gunDeactivate"),
    ("PrecursorGunCentralColumn", "disableGun"),
}


def field_direction(field, component=""):
    """trigger, listener or unclassified for a goal-named field."""
    if (component, field) in LISTENER_FIELD_OVERRIDES:
        return "listener"
    if "customgoal" in field.lower():
        return "unclassified"
    if field in TRIGGER_STORY_GOAL_FIELDS:
        return "trigger"
    if component == "OnGoalUnlockData" or field in LISTENER_FIELDS:
        return "listener"
    if LISTENER_FIELD.match(field):
        return "listener"
    if field in TRIGGER_FIELDS or TRIGGER_FIELD.search(field):
        return "trigger"
    return "unclassified"


def story_goal_direction(parent, component=""):
    """Direction for a serialized StoryGoal held in `parent` field."""
    if parent in TRIGGER_STORY_GOAL_FIELDS:
        return "trigger"
    # Ordered dialogue/data components hold each scheduled entry as a
    # StoryGoal in the array element field named `data`. The generic
    # `data` parent elsewhere stays unclassified: only the Ordered*
    # component shape establishes that these entries are scheduled in
    # sequence by the ordered tracker.
    if parent == "data" and component.startswith("Ordered"):
        return "trigger"
    direction = field_direction(parent, component)
    if direction != "unclassified":
        return direction
    if parent in TRIGGER_STORY_GOAL_PARENTS or parent.endswith("Goal"):
        return "trigger"
    if re.match(r"auroraWarning\d+$", parent):
        return "trigger"
    return "unclassified"
# Components whose `goals` array defines scheduled goals.
GOAL_TABLE_COMPONENTS = {
    "BiomeGoalData",
    "ItemGoalData",
    "LocationGoalData",
    "CompoundGoalData",
    "BranchingGoalData",
    "OrderedGoalData",
}
# Decompiled for code-literal evidence when present in the assembly.
# Types with goal-named fields are added from assembly metadata.
CODE_TYPES = [
    "Story.StoryGoal",
    "Story.CompoundGoal",
    "Story.CompoundGoalTracker",
    "Story.StoryGoalManager",
    "Story.StoryGoalScheduler",
    "StoryGoalCustomEventHandler",
    "PrecursorGunStoryEvents",
    "StoryHandTarget",
    # Code-literal goal keys also live in scanner self-scan, radio
    # playback and blueprint databox handling.
    "PDAScanner",
    "Radio",
    "BlueprintHandTarget",
]
STRING_FIELD = re.compile(
    r"^(\t*)string (\w+) = (\"(?:\\.|[^\"\\])*\")\s*$", re.M
)
STORY_GOAL_BLOCK = re.compile(r"^\t+StoryGoal (\w+)\s*$", re.M)


def _loads(raw):
    try:
        return json.loads(raw)
    except ValueError:
        return None


def parse_dump(text, component, source):
    """Evidence rows from one AssetStudio MonoBehaviour dump.

    Returns a list of dicts: key, kind (definition, trigger, listener,
    required, unclassified), component, field, source.
    """
    text = text.replace("\r\n", "\n")
    rows = []

    def add(key, kind, field):
        # A purely numeric/punctuation value in a goal-named string
        # field is a placeholder (for example enterCustomGoalText =
        # "1" on a generic hatch), not a goal key. Catalogue and
        # goal-table definitions are kept regardless: those sources
        # define the key space.
        if key and (
            kind.endswith("definition") or GOAL_KEY_LIKE.search(key)
        ):
            rows.append(
                {
                    "key": key,
                    "kind": kind,
                    "component": component,
                    "field": field,
                    "source": source,
                }
            )

    # Serialized StoryGoal objects: direction comes from the parent
    # field holding the object. disableOnGoal.key is a listener, not a
    # trigger, even though the object type is StoryGoal. A serialized
    # reference is not itself a definition; definitions come from the
    # PDA catalogue and the global goal tables. Precondition strings
    # inside the object are required-by evidence.
    lines = text.splitlines()
    for i, line in enumerate(lines):
        block = STORY_GOAL_BLOCK.match(line)
        if not block:
            continue
        indent = len(line) - len(line.lstrip("\t"))
        for child in lines[i + 1 :]:
            child_indent = len(child) - len(child.lstrip("\t"))
            if child.strip() and child_indent <= indent:
                break
            match = STRING_FIELD.match(child)
            if not match:
                continue
            field, value = match[2], _loads(match[3])
            if field == "key":
                add(
                    value,
                    story_goal_direction(block[1], component),
                    block[1] + ".key",
                )
            elif field == "data":
                add(value, "required", block[1] + ".preconditions")
            elif field == "trigger":
                # SunbeamGoal carries its prerequisite goal key in a
                # plain `trigger` string inside the StoryGoal block.
                add(value, "required", block[1] + ".trigger")

    # PDAData holds both the log catalogue and the encyclopedia
    # catalogue; the section header decides which definition a key
    # is. Counting encyclopedia keys as PDA log definitions made
    # catalogue-only encyclopedia entries read as log orphans.
    sections = [
        (m.start(), m[1])
        for m in re.finditer(r"^\tList`1 (\w+)\s*$", text, re.M)
    ]
    for match in STRING_FIELD.finditer(text):
        field, value = match[2], _loads(match[3])
        if not value:
            continue
        if component == "PDAData" and field == "key":
            section = ""
            for start, name in sections:
                if start < match.start():
                    section = name
            if section == "encyclopedia":
                add(value, "encyclopedia-definition", "encyclopedia.key")
            else:
                add(value, "pda-definition", "log.key")
        elif component in GOAL_TABLE_COMPONENTS and field == "key":
            add(value, "goal-table-definition", "goals.key")
            add(value, "trigger", "goals.key")
        elif component in GOAL_TABLE_COMPONENTS and field == "data":
            add(value, "required", "preconditions")
        elif component in ("BranchingGoalData", "BranchingGoalData2") and field == "trigger":
            # The goal that starts branch evaluation. branchOnStoryGoal
            # is the tested goal and remains a listener below.
            add(value, "required", field)
        elif component.startswith("Ordered") and field == "triggerGoalKeys":
            add(value, "required", field)
        elif "goal" in field.lower() or field in TRIGGER_STORY_GOAL_FIELDS:
            add(value, field_direction(field, component), field)
    return rows


def scan_code_text(text, type_name, known_keys):
    """Goal-key string literals in one decompiled type.

    Records the key, type and the call names on the same line, never the
    source line itself.
    """
    rows = []
    for line in text.splitlines():
        for literal in re.findall(r'"((?:\\.|[^"\\])*)"', line):
            value = _loads('"' + literal + '"')
            if value not in known_keys:
                continue
            calls = sorted(
                set(
                    re.findall(
                        r"\b(OnGoalComplete|Schedule|CompleteGoal|"
                        r"StoryGoalManager|NotifyGoalComplete|"
                        r"OnPlay|Trigger|Invoke)\b",
                        line,
                    )
                )
            )
            rows.append(
                {
                    "key": value,
                    "kind": "code-literal",
                    "component": type_name,
                    "field": ",".join(calls) or "literal",
                    "source": "Assembly-CSharp.dll",
                }
            )
    return rows


def assembly_literal_counts(dll_path, known_keys):
    """UTF-16LE occurrences of each key in the assembly.

    A hit proves the key exists as a literal somewhere in code or
    metadata; it does not prove a call site, so it is the weakest
    evidence kind and never upgrades a goal on its own.
    """
    data = Path(dll_path).read_bytes()
    counts = {}
    for key in known_keys:
        needle = key.encode("utf-16-le")
        count = 0
        start = 0
        while True:
            index = data.find(needle, start)
            if index < 0:
                break
            start = index + 2
            # Require non-identifier neighbours so a key that is a
            # prefix of a longer literal (Lifepod1 in Lifepod17)
            # does not count as an occurrence of the shorter key.
            before = data[index - 2 : index]
            after = data[index + len(needle) : index + len(needle) + 2]
            neighbours = b""
            if len(before) == 2 and before[1] == 0:
                neighbours += before[:1]
            if len(after) == 2 and after[1] == 0:
                neighbours += after[:1]
            if not re.search(rb"[A-Za-z0-9_]", neighbours):
                count += 1
        if count:
            counts[key] = count
    return counts


def verdict(kinds):
    if "trigger" in kinds:
        return "trigger-evidence"
    if "code-literal" in kinds:
        return "code-literal-only"
    if kinds & {"listener", "required", "unclassified"}:
        return "referenced-no-trigger"
    if kinds == {"encyclopedia-definition"}:
        return "encyclopedia-catalogue-only"
    if kinds == {"pda-definition"}:
        # A PDA catalogue entry with no other evidence. Scanning,
        # known tech and code unlock most of these; this verdict must
        # not be read as orphaned or deprecated.
        return "pda-catalogue-only"
    if kinds & {
        "pda-definition",
        "encyclopedia-definition",
        "goal-table-definition",
        "definition",
    }:
        return "definition-only"
    return "no-evidence"


def goal_notes(key, goal_verdict, kinds):
    notes = []
    if goal_verdict == "encyclopedia-catalogue-only":
        notes.append(
            "Encyclopedia catalogue entry only; scanning, story "
            "goals or code may unlock it without serialized "
            "trigger evidence."
        )
    if goal_verdict == "pda-catalogue-only":
        notes.append(
            "PDA catalogue entry only; scanning, known tech or code "
            "may unlock it without serialized trigger evidence."
        )
    if key.startswith("OnPlay") and goal_verdict == "referenced-no-trigger":
        # Explicit key-name rule, flagged as such: OnPlay* goals are
        # completed by radio/dialogue playback code, so serialized
        # listener/precondition references without a serialized
        # trigger are expected rather than evidence of an orphan.
        notes.append(
            "OnPlay* playback goal referenced as listener/precondition; "
            "playback completion is code-driven and is not proven or "
            "disproven by serialized evidence."
        )
    return notes


def build_report(rows, literal_counts, extra_keys=()):
    evidence = collections.defaultdict(list)
    for row in rows:
        evidence[row["key"]].append(row)
    goals = {}
    for key in sorted(set(evidence) | set(extra_keys) | set(literal_counts)):
        entries = evidence.get(key, [])
        kinds = {entry["kind"] for entry in entries}
        goal_verdict = verdict(kinds)
        goals[key] = {
            "verdict": goal_verdict,
            "kinds": sorted(kinds),
            "notes": goal_notes(key, goal_verdict, kinds),
            "assembly_literal_count": literal_counts.get(key, 0),
            "evidence": sorted(
                entries,
                key=lambda e: (e["kind"], e["component"], e["field"], e["source"]),
            ),
        }
    summary = collections.Counter(goal["verdict"] for goal in goals.values())
    return goals, dict(sorted(summary.items()))


def summary_payload(goals, summary, coverage, code_coverage):
    """Short report: verdict lists separated by what they actually mean."""
    by_verdict = collections.defaultdict(list)
    for key in sorted(goals):
        by_verdict[goals[key]["verdict"]].append(key)
    code_complete = bool(code_coverage.get("complete"))
    provisional = not coverage.get("complete") or not code_complete
    return {
        "coverage": coverage,
        "code_coverage": code_coverage,
        "summary": summary,
        "provisional": provisional,
        "provisional_reason": (
            "Bundle or code coverage is incomplete, so goals without "
            "trigger evidence may still be triggered by unscanned "
            "bundles or undecompiled code."
            if provisional
            else None
        ),
        "pda_catalogue_only": by_verdict.get("pda-catalogue-only", []),
        "referenced_no_trigger": by_verdict.get("referenced-no-trigger", []),
        "definition_only": by_verdict.get("definition-only", []),
        "code_literal_only": by_verdict.get("code-literal-only", []),
        "no_evidence": by_verdict.get("no-evidence", []),
        # Kept for compatibility; the separated lists above are the
        # meaningful reading, since PDA catalogue entries are usually
        # unlocked by scanning, known tech or code.
        "no_trigger_evidence": sorted(
            key
            for key, goal in goals.items()
            if goal["verdict"] != "trigger-evidence"
        ),
    }


# ---------- locating the game and helpers ----------


def find_data_root(game):
    """Accept install folder, .app bundle, or the data folder itself."""
    game = Path(game).expanduser().resolve()
    candidates = [game]
    candidates += sorted(game.glob("*.app/Contents/Resources/Data"))
    candidates += sorted(game.glob("*_Data"))
    candidates += [game / "Contents/Resources/Data"]
    for candidate in candidates:
        if (candidate / "Managed/Assembly-CSharp.dll").is_file():
            return candidate
    raise SystemExit(
        "Could not find Managed/Assembly-CSharp.dll under "
        f"{game}. Pass the game install folder, the .app, or its data folder."
    )


def find_bundles(root):
    """Every serialized file that can hold MonoBehaviours."""
    bundles = []
    for pattern in ("*.bundle", "*.assets", "level*", "sharedassets*"):
        bundles += [
            p
            for p in root.rglob(pattern)
            if p.is_file() and not p.name.endswith((".resS", ".resource"))
        ]
    # resources.assets matches both *.assets and itself; de-duplicate.
    return sorted(set(bundles))


def tool_config_candidates():
    home = Path.home()
    candidates = []
    # A custom Atlas data directory holds tools/ itself; the pointer
    # naming it lives in the OS config location.
    pointers = [
        home / "Library/Preferences/Atlas/data-directory.json",
        home / ".config/Atlas/data-directory.json",
    ]
    appdata = os.environ.get("APPDATA")
    if appdata:
        pointers.append(Path(appdata) / "Atlas/data-directory.json")
    for pointer in pointers:
        try:
            root = json.loads(pointer.read_text(encoding="utf-8-sig"))[
                "data_directory"
            ]
            candidates.append(Path(root) / "tools/tool-config.json")
        except (OSError, ValueError, KeyError, TypeError):
            pass
    candidates += [
        home / "Library/Application Support/Atlas/tools/tool-config.json",
        home / ".local/share/Atlas/tools/tool-config.json",
    ]
    appdata = os.environ.get("APPDATA")
    if appdata:
        candidates.append(Path(appdata) / "Atlas/tools/tool-config.json")
    return candidates


def discover_tools(args):
    config = {}
    explicit = getattr(args, "tool_config", None)
    for candidate in [explicit] if explicit else tool_config_candidates():
        if candidate and Path(candidate).expanduser().is_file():
            config = json.loads(
                Path(candidate).expanduser().read_text(encoding="utf-8-sig")
            )
            break
    assetstudio = args.assetstudio or config.get("assetstudio")
    schema_probe = args.schema_probe or config.get("schema_probe")
    if not schema_probe:
        repo_probe = (
            Path(__file__).resolve().parents[1]
            / "importer/SchemaProbe/published/SchemaProbe.dll"
        )
        if repo_probe.is_file():
            schema_probe = str(repo_probe)
    dotnet = args.dotnet or config.get("dotnet") or "dotnet"
    return assetstudio, schema_probe, dotnet


# ---------- running the helpers ----------


def command_parts(command, windows=None):
    """Split a helper command without mangling Windows paths.

    The configured dotnet value is normally one executable path, which
    may contain backslashes and spaces (``C:\\Program Files\\...``), so
    an existing file is taken whole. A compound command (used by tests
    to stand a script in for dotnet) is split with the host's rules:
    POSIX shlex treats backslash as an escape and would strip every
    separator from a Windows path, so Windows splitting keeps
    backslashes literal and only strips surrounding quotes.
    """
    if isinstance(command, (list, tuple)):
        return [str(part) for part in command]
    text = str(command).strip()
    candidate = Path(text).expanduser()
    if candidate.is_file():
        return [str(candidate)]
    if windows is None:
        windows = os.name == "nt"
    if not windows:
        return shlex.split(text)
    parts = []
    for part in shlex.split(text, posix=False):
        if len(part) >= 2 and part[0] == part[-1] and part[0] in "\"'":
            part = part[1:-1]
        parts.append(part)
    return parts


def dump_bundles(root, bundles, assetstudio, dotnet, work, limit=None):
    """AssetStudio MonoBehaviour dump per bundle; parse and discard.

    Returns (rows, coverage). A failed or skipped bundle makes the
    coverage incomplete, which the report states plainly.
    """
    managed = root / "Managed"
    rows = []
    coverage = {"bundles_total": len(bundles), "bundles_dumped": 0, "failures": []}
    selected = bundles[:limit] if limit else bundles
    if limit and limit < len(bundles):
        coverage["limited_to"] = limit
    for index, bundle in enumerate(selected):
        out = work / f"bundle-{index}"
        out.mkdir(parents=True, exist_ok=True)
        source = bundle.relative_to(root).as_posix()
        command = [
            *command_parts(dotnet),
            str(assetstudio),
            str(bundle),
            "-o",
            str(out),
            "-m",
            "dump",
            "-t",
            "monoBehaviour",
            "-g",
            "none",
            "-f",
            "assetName_pathID",
            "--assembly-folder",
            str(managed),
        ]
        env = dict(os.environ, DOTNET_ROLL_FORWARD="Major")
        try:
            proc = subprocess.run(
                command, capture_output=True, text=True, timeout=1800, env=env
            )
        except Exception as error:  # timeout, missing dotnet, ...
            coverage["failures"].append({"source": source, "error": str(error)})
            continue
        if proc.returncode != 0:
            coverage["failures"].append(
                {
                    "source": source,
                    "error": (proc.stderr or proc.stdout)[-500:].strip(),
                }
            )
            continue
        coverage["bundles_dumped"] += 1
        for dump in sorted(out.rglob("*.txt")):
            component = re.split(r"\s*@|_#", dump.stem)[0]
            rows += parse_dump(
                dump.read_text(encoding="utf-8-sig", errors="replace"),
                component,
                source,
            )
        print(f"[{index + 1}/{len(selected)}] {source}", file=sys.stderr)
    coverage["complete"] = (
        coverage["bundles_dumped"] == coverage["bundles_total"]
        and not coverage["failures"]
    )
    return rows, coverage


def goal_field_types(assembly):
    """Types with goal-named fields, from assembly metadata names only."""
    try:
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        import atlas_inventory

        info = atlas_inventory.dotnet_names(assembly)
    except Exception:
        return []
    types = []
    for entry in info["types"]:
        if any("goal" in field.lower() for field in entry["fields"]):
            # Prefer the metadata full name: nested types carry an
            # empty namespace column, and their leaf name alone can be
            # ambiguous in SchemaProbe.
            name = entry.get("full_name") or (
                entry["namespace"] + "." + entry["name"]
                if entry["namespace"]
                else entry["name"]
            )
            types.append(name)
    return types


def _safe_type_filename(name):
    return "".join(c if c.isalnum() or c in "_." else "_" for c in name)


def decompile_evidence(assembly, schema_probe, dotnet, work, known_keys):
    """Code-literal rows from decompiled story/goal types.

    One unresolvable type must not discard every other type's evidence:
    try the batch first, keep whatever it wrote, then retry each missing
    type individually and record failures separately. Code coverage is
    complete only when every requested type decompiled.
    """
    if not schema_probe or not Path(schema_probe).is_file():
        return [], {
            "requested_types": [],
            "decompiled_types": [],
            "failed_types": [],
            "complete": False,
            "error": "SchemaProbe not found",
        }
    wanted = sorted(set(CODE_TYPES) | set(goal_field_types(assembly)))
    out = work / "code"
    out.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, DOTNET_ROLL_FORWARD="Major")
    base = [*command_parts(dotnet), str(schema_probe)]

    def run(command):
        try:
            return subprocess.run(
                command, capture_output=True, text=True, timeout=1800, env=env
            )
        except Exception as error:  # timeout, missing dotnet, ...
            return error

    batch = run(
        [
            *base,
            "--decompile-types",
            str(assembly),
            ",".join(wanted),
            str(out),
        ]
    )
    batch_error = None
    if isinstance(batch, Exception):
        batch_error = str(batch)
    elif batch.returncode != 0:
        batch_error = (batch.stderr or batch.stdout)[-500:].strip()

    def written(name):
        path = out / (_safe_type_filename(name) + ".cs")
        return path if path.is_file() and path.stat().st_size else None

    failed = {}
    for name in wanted:
        if written(name):
            continue
        single_out = out / (_safe_type_filename(name) + ".cs")
        proc = run(
            [*base, "--decompile-type", str(assembly), name, str(single_out)]
        )
        if isinstance(proc, Exception):
            failed[name] = str(proc)
        elif proc.returncode != 0 or not written(name):
            failed[name] = (
                (proc.stderr or proc.stdout)[-500:].strip()
                or "SchemaProbe wrote no output"
            )

    rows = []
    done = []
    for name in wanted:
        path = written(name)
        if not path:
            continue
        done.append(name)
        rows += scan_code_text(
            path.read_text(encoding="utf-8-sig", errors="replace"),
            name,
            known_keys,
        )
    coverage = {
        "requested_types": wanted,
        "decompiled_types": done,
        "failed_types": sorted(failed),
        "failures": [
            {"type": name, "error": failed[name]} for name in sorted(failed)
        ],
        "complete": not failed and len(done) == len(wanted),
    }
    if batch_error and failed:
        coverage["batch_error"] = batch_error
    return rows, coverage

def events_json_keys(path):
    """Goal ids from an Atlas events.json, so orphans are still audited."""
    if not path:
        return []
    data = json.loads(Path(path).expanduser().read_text(encoding="utf-8-sig"))
    events = data.get("events", data if isinstance(data, list) else [])
    return [event["id"] for event in events if event.get("id")]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("game", type=Path, help="game install/data folder (read-only)")
    parser.add_argument(
        "-o", "--output", type=Path, default=Path("event-reachability-audit.zip")
    )
    parser.add_argument("--assetstudio", type=Path, help="path to AssetStudioModCLI.dll")
    parser.add_argument("--schema-probe", type=Path, help="path to SchemaProbe.dll")
    parser.add_argument("--tool-config", type=Path, help="Atlas tool-config.json")
    parser.add_argument("--dotnet", help="dotnet executable")
    parser.add_argument(
        "--events-json",
        type=Path,
        help="Atlas events.json; its goal ids are audited even if undefined in game data",
    )
    parser.add_argument(
        "--limit", type=int, help="only dump first N bundles (smoke test, incomplete)"
    )
    args = parser.parse_args(argv)

    root = find_data_root(args.game)
    assetstudio, schema_probe, dotnet = discover_tools(args)
    if not assetstudio or not Path(assetstudio).expanduser().is_file():
        parser.error(
            "AssetStudioModCLI.dll not found. Run an Atlas import once so it "
            "downloads its tools, or pass --assetstudio /path/to/AssetStudioModCLI.dll"
        )
    assembly = root / "Managed/Assembly-CSharp.dll"
    bundles = find_bundles(root)
    print(f"{len(bundles)} bundle/scene files under {root.name}", file=sys.stderr)

    with tempfile.TemporaryDirectory(prefix="atlas-event-audit-") as td:
        work = Path(td)
        rows, coverage = dump_bundles(
            root, bundles, assetstudio, dotnet, work, args.limit
        )
        known_keys = {row["key"] for row in rows} | set(
            events_json_keys(args.events_json)
        )
        code_rows, code_coverage = decompile_evidence(
            assembly, schema_probe, dotnet, work, known_keys
        )
        rows += code_rows
        literal_counts = assembly_literal_counts(assembly, known_keys)

    goals, summary = build_report(
        rows, literal_counts, events_json_keys(args.events_json)
    )
    report = {
        "format": "atlas-event-reachability-audit/1",
        "game_folder_name": root.name,
        "note": (
            "Goal keys and evidence kinds only. No dialogue, game files or "
            "decompiled source. 'pda-catalogue-only', 'definition-only' "
            "and 'no-evidence' mean no trigger was found in the scanned "
            "sources, not proven deprecated. PDA entries are commonly "
            "unlocked by scanning, known tech or code."
        ),
        "coverage": coverage,
        "code_coverage": code_coverage,
        "summary": summary,
        "goals": goals,
    }
    out = args.output.expanduser()
    if out.suffix.lower() == ".zip":
        with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as archive:
            archive.writestr(
                "audit.json", json.dumps(report, ensure_ascii=False, indent=1)
            )
            archive.writestr(
                "summary.json",
                json.dumps(
                    summary_payload(goals, summary, coverage, code_coverage),
                    indent=2,
                ),
            )
    else:
        out.write_text(json.dumps(report, ensure_ascii=False, indent=1), encoding="utf-8")
    print(json.dumps(summary, indent=2))
    if not coverage["complete"] or not code_coverage.get("complete"):
        print(
            "WARNING: bundle or code coverage incomplete; verdicts "
            "without trigger evidence are provisional, not conclusive.",
            file=sys.stderr,
        )
    print(f"Wrote {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
