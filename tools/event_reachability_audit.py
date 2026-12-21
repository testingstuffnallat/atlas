#!/usr/bin/env python3
"""Audit whether story goals have any trigger evidence in a game install.

Standalone terminal tool, separate from the Atlas GUI. It uses the same
local extraction helpers Atlas already downloads (AssetStudioModCLI for
serialized MonoBehaviour dumps, SchemaProbe for decompiling selected
story types) and writes a small zip of goal keys and evidence kinds.

It answers one question: for every goal key defined in the PDA catalogue
and the global goal tables, is there evidence anything can trigger it?

Evidence collected, per goal key:
  - definition: PDA catalogue entry, global goal-table entry, or a
    serialized StoryGoal object in a prefab/scene/handler
  - serialized trigger: a goal-typed string field (goal, triggerGoal,
    storyGoal, ...) in any MonoBehaviour dump from any bundle/scene
  - serialized listener: fields that only react to a goal
    (disableOnGoal, branchOnStoryGoal, prerequisiteGoal, OnGoalUnlock)
  - required-by: compound/ordered/branching preconditions naming it
  - code literal: the key as a string literal in decompiled story types,
    plus a raw UTF-16 literal count in Assembly-CSharp.dll

A goal with no trigger evidence is reported as "no-evidence", never as
proven deprecated: code can build keys dynamically, and a scan that
skipped or failed bundles is marked incomplete in the summary.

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
    "triggerIfTrue",
    "triggerIfFalse",
}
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
        if key:
            rows.append(
                {
                    "key": key,
                    "kind": kind,
                    "component": component,
                    "field": field,
                    "source": source,
                }
            )

    # Serialized StoryGoal objects: the key inside one is a goal some
    # component holds ready to schedule, so it is both a definition and
    # trigger evidence. Precondition strings inside it are required-by.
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
                add(value, "definition", block[1] + ".key")
                add(value, "trigger", block[1] + ".key")
            elif field == "data":
                add(value, "required", block[1] + ".preconditions")

    for match in STRING_FIELD.finditer(text):
        field, value = match[2], _loads(match[3])
        if not value:
            continue
        if component == "PDAData" and field == "key":
            add(value, "definition", "log.key")
        elif component in GOAL_TABLE_COMPONENTS and field == "key":
            add(value, "definition", "goals.key")
            add(value, "trigger", "goals.key")
        elif component in GOAL_TABLE_COMPONENTS and field == "data":
            add(value, "required", "preconditions")
        elif component == "OnGoalUnlockData" and field == "goal":
            add(value, "listener", field)
        elif field in TRIGGER_FIELDS:
            add(value, "trigger", field)
        elif field in LISTENER_FIELDS:
            add(value, "listener", field)
        elif "goal" in field.lower():
            add(value, "unclassified", field)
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
        count = data.count(needle)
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
    if "definition" in kinds:
        return "definition-only"
    return "no-evidence"


def build_report(rows, literal_counts, extra_keys=()):
    evidence = collections.defaultdict(list)
    for row in rows:
        evidence[row["key"]].append(row)
    goals = {}
    for key in sorted(set(evidence) | set(extra_keys) | set(literal_counts)):
        entries = evidence.get(key, [])
        kinds = {entry["kind"] for entry in entries}
        goals[key] = {
            "verdict": verdict(kinds),
            "kinds": sorted(kinds),
            "assembly_literal_count": literal_counts.get(key, 0),
            "evidence": sorted(
                entries,
                key=lambda e: (e["kind"], e["component"], e["field"], e["source"]),
            ),
        }
    summary = collections.Counter(goal["verdict"] for goal in goals.values())
    return goals, dict(sorted(summary.items()))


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
            *shlex.split(str(dotnet)),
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
            name = (
                entry["namespace"] + "." + entry["name"]
                if entry["namespace"]
                else entry["name"]
            )
            types.append(name)
    return types


def decompile_evidence(assembly, schema_probe, dotnet, work, known_keys):
    """Code-literal rows from decompiled story/goal types."""
    if not schema_probe or not Path(schema_probe).is_file():
        return [], {"decompiled_types": [], "error": "SchemaProbe not found"}
    wanted = sorted(set(CODE_TYPES) | set(goal_field_types(assembly)))
    out = work / "code"
    out.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, DOTNET_ROLL_FORWARD="Major")
    proc = subprocess.run(
        [
            *shlex.split(str(dotnet)),
            str(schema_probe),
            "--decompile-types",
            str(assembly),
            ",".join(wanted),
            str(out),
        ],
        capture_output=True,
        text=True,
        timeout=1800,
        env=env,
    )
    if proc.returncode != 0:
        return [], {
            "decompiled_types": [],
            "error": (proc.stderr or proc.stdout)[-500:].strip(),
        }
    rows = []
    done = []
    for source in sorted(out.glob("*.cs")):
        type_name = source.stem
        done.append(type_name)
        rows += scan_code_text(
            source.read_text(encoding="utf-8-sig", errors="replace"),
            type_name,
            known_keys,
        )
    return rows, {"decompiled_types": done}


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
            "decompiled source. 'definition-only' and 'no-evidence' mean no "
            "trigger was found in the scanned sources, not proven deprecated."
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
                    {
                        "coverage": coverage,
                        "code_coverage": code_coverage,
                        "summary": summary,
                        "no_trigger_evidence": sorted(
                            key
                            for key, goal in goals.items()
                            if goal["verdict"] != "trigger-evidence"
                        ),
                    },
                    indent=2,
                ),
            )
    else:
        out.write_text(json.dumps(report, ensure_ascii=False, indent=1), encoding="utf-8")
    print(json.dumps(summary, indent=2))
    if not coverage["complete"]:
        print(
            "WARNING: coverage incomplete; no-evidence verdicts are not conclusive.",
            file=sys.stderr,
        )
    print(f"Wrote {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
