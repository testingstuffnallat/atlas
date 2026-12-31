#!/usr/bin/env python3
"""Join locally extracted PDA/scanner, prefab, crafting and code evidence into an item reference.

Unknown mechanics stay absent. Serialized defaults are labelled separately from
runtime rules. No table in this source contains copied game values or game text.
"""

from import_status import status
import argparse, collections, json, re, math
from pathlib import Path
from dump_parse import dump_scalar
from extract_encyclopedia import jsonc
from fauna_aggression import aggression_evidence, merge_evidence
from evidence_utils import curve, evaluate, human, number, scalar
from warper_info import warper_properties


def scanner_records(text):
    match = re.search(r"^\tList`1 scanner\n(.*?)(?=^\t[^\t]|\Z)", text, re.M | re.S)
    if not match:
        return []
    return [
        dict(re.findall(r"^\t{4}\w+ (\w+) = (.*)$", block, re.M))
        for block in re.split(r"^\t{3}\[\d+\]\n", match[1], flags=re.M)[1:]
    ]


def unique_scanner_records(text):
    """Scanner records with game Initialize semantics applied.

    PDAScanner.Initialize keeps the first record per TechType key,
    drops TechType.None, and clamps totalFragments to 1..30. A
    later duplicate record never takes effect in game, so it must
    not publish a second scan route here.
    """
    seen = set()
    records = []
    for scan in scanner_records(text):
        try:
            key = int(scan.get("key", 0))
        except ValueError:
            continue
        if not key or key in seen:
            continue
        seen.add(key)
        try:
            total = int(scan.get("totalFragments", 1))
        except ValueError:
            total = 1
        scan = dict(scan, totalFragments=str(max(1, min(30, total))))
        records.append(scan)
    return records


def component_rows(text):
    """Retain nested serialized numeric/string fields without confusing PPtr IDs for statistics."""
    rows = []
    path = []
    for line in text.splitlines():
        level = len(line) - len(line.lstrip("\t"))
        line = line.strip()
        # Container stack preserves curves/arrays, so repeated `value` rows have distinct labels.
        while path and path[-1][0] >= level:
            path.pop()
        m = re.match(
            r"(?:(?:bool|UInt8|SInt\d+|UInt\d+|int|float|double|string) )?(\w+) = (.*)",
            line,
        )
        if m:
            key, value = m.groups()
            if key.startswith("m_") or key in (
                "size",
                "version",
                "currentVersion",
                "_currentVersion",
            ):
                continue
            if value in ("True", "False"):
                value = "Yes" if value == "True" else "No"
            elif value.startswith('"'):
                try:
                    value = json.loads(value)
                except ValueError:
                    continue
            if not str(value).strip():
                continue
            label = " / ".join(
                [p[1] for p in path if p[1] not in ("Base", "Array", "data")]
                + [human(key)]
            )
            rows.append({"label": label, "value": str(value)})
        elif "=" not in line:
            parts = line.split(" ", 1)
            if len(parts) == 2 and not line.startswith("PPtr<"):
                path.append((level, parts[1]))
            elif re.match(r"\[\d+\]", line):
                path.append((level, line))
    return rows


def acquisition_routes(text, enum):
    routes = collections.defaultdict(list)

    def section(name):
        m = re.search(
            r"^\tList`1 " + name + r"\n(.*?)(?=^\t[^\t]|\Z)", text, re.M | re.S
        )
        return m[1] if m else ""

    def add(tech, method, description, source):
        if tech:
            routes[tech].append(
                {"method": method, "description": description, "source": source}
            )

    for n in re.findall(r"SInt32 data = (\d+)", section("defaultTech")):
        add(
            enum.get(int(n)),
            "Default Blueprint",
            "Blueprint available at the start of the game.",
            "PDAData.defaultTech / KnownTech.Initialize",
        )
    for scan in unique_scanner_records(text):
        target = enum.get(int(scan.get("blueprint", 0)))
        trigger = enum.get(int(scan.get("key", 0)))
        if target and target != "None":
            # The blueprint unlocks when the scan count reaches
            # totalFragments, whether or not the target is flagged
            # as a fragment; isFragment only marks fragment objects.
            total = int(scan.get("totalFragments", 1))
            add(
                target,
                "Blueprint Scanning",
                f"Scan {trigger}; "
                + (
                    f"{total} scans required."
                    if total > 1
                    else "scanner unlock."
                )
                + (
                    " Listed as locked in the PDA from the start."
                    if scan.get("locked") == "True"
                    else ""
                ),
                "PDAData.scanner",
            )
    analysed = set()
    for block in re.split(r"^\t{3}\[\d+\]\n", section("analysisTech"), flags=re.M)[1:]:
        trigger = re.search(r"SInt32 techType = (\d+)", block)
        unlock = re.search(
            r"List`1 unlockTechTypes\n(.*?)(?=\n\t{4}[^\t]|\Z)", block, re.S
        )
        # KnownTech.Analyze runs once per TechType: a second
        # analysis record for the same trigger never fires.
        if trigger and int(trigger[1]) in analysed:
            continue
        if trigger:
            analysed.add(int(trigger[1]))
        if trigger and unlock:
            for n in re.findall(r"SInt32 data = (\d+)", unlock[1]):
                add(
                    enum.get(int(n)),
                    "Item Analysis",
                    "KnownTech analysis of "
                    + enum.get(int(trigger[1]), trigger[1])
                    + ".",
                    "PDAData.analysisTech / KnownTech.Analyze",
                )
    compounded = set()
    for block in re.split(r"^\t{3}\[\d+\]\n", section("compoundTech"), flags=re.M)[1:]:
        target = re.search(r"SInt32 techType = (\d+)", block)
        # ValidateCompoundTech keeps the first record per target
        # and drops None dependencies and empty dependency lists.
        if target and int(target[1]) not in compounded:
            compounded.add(int(target[1]))
            dependencies = [
                enum.get(int(n), n)
                for n in re.findall(r"SInt32 data = (\d+)", block)
                if int(n) and enum.get(int(n)) != "None"
            ]
            if not dependencies:
                continue
            add(
                enum.get(int(target[1])),
                "Combined Blueprints",
                "Requires all: " + ", ".join(dependencies) + ".",
                "PDAData.compoundTech / KnownTech",
            )
    return routes


def event_acquisition_description(event):
    """Describe an encyclopedia grant without dropping its actual conditions.

    Event triggers such as "Serialized story condition:" are headings for the
    condition list, not the condition itself. Keep that context, then append
    every recovered condition so compound prerequisites and delays remain
    visible in Encyclopedia acquisition details.
    """
    trigger = str(event.get("trigger", "")).strip()
    conditions = [
        str(condition).strip()
        for condition in event.get("conditions", [])
        if str(condition).strip()
    ]
    if trigger and conditions:
        return trigger + " " + "; ".join(conditions)
    return trigger or "; ".join(conditions) or event["title"]


def read(path, default):
    return (
        json.loads(path.read_text(encoding="utf-8-sig"))
        if path and path.is_file()
        else default
    )


DETAILS_PARTS = ("statistics", "acquisition", "game-reference")


def split_document(document, only):
    """Partition one details document into its format-v2 section shape."""
    entries = document.get("entries", {})
    provenance = document.get("provenance", {})
    if only == "statistics":
        return {
            "schema_version": document.get("schema_version", 1),
            "entries": {
                entry_id: {
                    k: v
                    for k, v in entry.items()
                    if k in ("sections", "techtypes", "aggression")
                }
                for entry_id, entry in entries.items()
            },
            "provenance": {
                k: v for k, v in provenance.items() if k != "acquisition_coverage"
            },
        }
    if only == "acquisition":
        return {
            "schema_version": document.get("schema_version", 1),
            "entries": {
                entry_id: {
                    k: v
                    for k, v in entry.items()
                    if k in ("acquisition", "techtypes")
                }
                for entry_id, entry in entries.items()
            },
            "provenance": {
                k: provenance[k]
                for k in ("method", "acquisition_coverage")
                if provenance.get(k) is not None
            },
        }
    if only == "game-reference":
        return {
            "schema_version": document.get("schema_version", 1),
            "entries": document.get("extra_entries", []),
            "provenance": (
                {"method": provenance["method"]}
                if provenance.get("method") is not None
                else {}
            ),
        }
    return document


def build(
    encyclopedia,
    pda,
    enum_path,
    tech_data,
    prefab_data,
    code_dir,
    metadata=None,
    tech_info=None,
    recipes=None,
    events=None,
    overlay_sites=None,
    only=None,
):
    if only not in (None, *DETAILS_PARTS):
        raise ValueError("Unknown encyclopedia-details split: " + str(only))
    # Sibling derivations are guarded where the split document
    # (including provenance) is unchanged: statistics skips
    # acquisition routes, acquisition/game-reference skip
    # sections/aggression, game-reference skips both. The
    # tech-to-entry join and extra-entry census stay shared,
    # because every part's entry set depends on them.
    want_sections = only in (None, "statistics")
    want_acquisition = only in (None, "acquisition")
    enum = {
        int(n): s
        for s, n in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)", enum_path.read_text(encoding="utf-8-sig"), re.M
        )
    }
    pda_text = pda.read_text(encoding="utf-8-sig").replace("\r\n", "\n")
    doc = read(encyclopedia, {"entries": []})
    prefabs = read(prefab_data, {"by_tech": {}})
    meta = read(metadata, {"types": []})
    info = read(tech_info, {})
    recipe_list = read(recipes, [])
    event_list = read(events, {"events": []})
    site_list = read(overlay_sites, {"sites": []}).get("sites", [])
    # Keys that were expected to name an encyclopedia entry but did
    # not resolve are genuine coverage gaps. A PDA log goal whose key
    # has no encyclopedia entry is expected: the PDA log catalogue and
    # the encyclopedia overlap only partly, so those keys are recorded
    # separately instead of inflating the unresolved list.
    unresolved = collections.defaultdict(set)
    pda_log_only = collections.defaultdict(set)
    td = {
        enum.get(e["techType"], str(e["techType"])): e
        for e in jsonc(tech_data)["entries"]
    }
    entries = {
        e["id"]: {"sections": [], "acquisition": [], "techtypes": []}
        for e in doc["entries"]
    }
    def resolve_entry(key, source, *, pda_log=False):
        """Exact, then unique casefold, then unique last path segment.

        ``pda_log`` marks a key that names a PDA log goal: resolving
        to an encyclopedia entry is a route, but not resolving only
        means the log has no encyclopedia counterpart. Every other
        caller names an encyclopedia entry directly, so a miss there
        is an unresolved coverage gap tagged with its source.
        """
        if key in entries:
            return key
        for candidate in (str(key).casefold(), str(key).replace("\\", "/").rsplit("/", 1)[-1].casefold()):
            matches = [k for k in entries if k.casefold() == candidate or k.replace("\\", "/").rsplit("/", 1)[-1].casefold() == candidate]
            if len(matches) == 1:
                return matches[0]
        if pda_log:
            pda_log_only[str(key)].add(source)
        else:
            unresolved[str(key)].add(source)
        return None

    tech_to_entries = collections.defaultdict(set)
    enum_names = collections.defaultdict(list)
    for name, number in re.findall(r"^\s*(\w+)\s*=\s*(\d+)", enum_path.read_text(encoding="utf-8-sig"), re.M):
        enum_names[int(number)].append(name)
    alias_names = {name for names in enum_names.values() for name in names}
    for key in entries:
        segment = key.replace("\\", "/").rsplit("/", 1)[-1]
        for name in (key, segment):
            if name in alias_names:
                tech_to_entries[name].add(key)
    for scan in unique_scanner_records(pda_text):
        raw_key = json.loads(scan.get("encyclopedia", '""'))
        key = resolve_entry(raw_key, "PDAData.scanner.encyclopedia") if raw_key else None
        tech = enum.get(int(scan["key"])) if "key" in scan else None
        if key and tech:
            tech_to_entries[tech].add(key)
            if not want_acquisition:
                continue
            seconds = float(scan.get("scanTime", 0))
            total = int(scan.get("totalFragments", 1))
            # PDAScanner.Unlock adds the encyclopedia entry on the
            # first completed scan, even when the blueprint needs
            # further scans to reach totalFragments.
            entries[key]["acquisition"].append(
                {
                    "method": "Scanning",
                    "description": f"Scan {tech}; scan duration {seconds:g} seconds"
                    + (
                        f"; entry on first scan, blueprint after {total} scans"
                        if total > 1
                        else ""
                    )
                    + ".",
                    "source": "PDAData.scanner",
                }
            )
    # PDAEncyclopedia.Initialize silently adds every entry whose
    # serialized unlocked flag is set, so those entries are
    # obtained from the start. Publish that as a Default route
    # (default blueprint ownership via defaultTech is a separate
    # route below).
    if want_acquisition:
        for authored in doc["entries"]:
            if authored.get("unlocked") and authored["id"] in entries:
                entries[authored["id"]]["acquisition"].append(
                    {
                        "method": "Default",
                        "description": "Unlocked from the start of the game.",
                        "source": "PDAData.encyclopedia unlocked / PDAEncyclopedia.Initialize",
                    }
                )
        # Scanner specials are granted by hard-coded
        # PDAEncyclopedia.Add calls in PDAScanner.Scan, not by a
        # scanner definition. Only publish a special when the
        # decompiled scanner code being imported actually contains
        # that grant and the entry exists in this import.
        scanner_code = ""
        if code_dir:
            scanner_path = Path(code_dir) / "PDAScanner.cs"
            if scanner_path.is_file():
                scanner_code = scanner_path.read_text(encoding="utf-8-sig")
        specials = {
            "Infection": "Scan an infected creature (not yourself).",
            "CuredCreature": "Scan an infected creature whose infected amount is below 0.15.",
            "HeroPeeper": "Scan a Peeper with enzymeAmount above zero.",
            "AquariumPeeper": "Scan a Peeper flagged as in the prison aquarium.",
        }
        for key, description in specials.items():
            if f'PDAEncyclopedia.Add("{key}"' not in scanner_code:
                continue
            entry_key = next(
                (k for k in entries if k.casefold() == key.casefold()), None
            )
            if entry_key:
                entries[entry_key]["acquisition"].append(
                    {
                        "method": "Scanning",
                        "description": description,
                        "source": "PDAScanner.Scan",
                    }
                )
    # AnalysisTech story goals fire when the trigger TechType is
    # first known (KnownTech.Analyze). An encyclopedia-type goal, or
    # a goal key naming an entry, is an acquisition route for that
    # entry; the blueprint side is already in acquisition_routes.
    analysis_section = re.search(
        r"^\tList`1 analysisTech\n(.*?)(?=^\t[^\t]|\Z)", pda_text, re.M | re.S
    )
    analysed = set()
    if analysis_section and want_acquisition:
        for block in re.split(
            r"^\t{3}\[\d+\]\n", analysis_section[1], flags=re.M
        )[1:]:
            trigger = re.search(r"SInt32 techType = (\d+)", block)
            if not trigger or int(trigger[1]) in analysed:
                continue
            analysed.add(int(trigger[1]))
            goals = block.split("storyGoals", 1)[-1] if "storyGoals" in block else ""
            for goal_key, goal_type, delay in re.findall(
                r'string key = ("(?:\\.|[^"\\])*")\s*\n\s*SInt32 goalType = (-?\d+)\s*\n\s*float delay = (-?[\d.]+)',
                goals,
            ):
                key = json.loads(goal_key)
                if not key.strip() or (
                    int(goal_type) not in (0, 2) and key not in entries
                ):
                    continue
                entry_key = resolve_entry(
                    key,
                    "PDAData.analysisTech.storyGoals",
                    pda_log=int(goal_type) == 0,
                )
                if entry_key:
                    entries[entry_key]["acquisition"].append(
                        {
                            "method": "Item Analysis",
                            "description": "KnownTech analysis of "
                            + enum.get(int(trigger[1]), trigger[1])
                            + " triggers story goal "
                            + key
                            + (
                                f" after {float(delay):g} game-time seconds."
                                if float(delay)
                                else "."
                            ),
                            "source": "PDAData.analysisTech / KnownTech.Analyze",
                        }
                    )
    extra = []
    recipe_by_tech = {r["tech_type"]: r for r in recipe_list}
    routes = acquisition_routes(pda_text, enum)
    all_tech = (
        set(td)
        | set(prefabs.get("by_tech", {}))
        | set(info.get("by_tech", {}))
        | set(recipe_by_tech)
        | set(routes)
        | {u.get("tech") for e in event_list["events"] for u in e.get("blueprint_unlocks", [])}
        | {s.get("properties", {}).get("TechType") for s in site_list if s.get("kind") == "DataBox"}
    )
    all_tech.discard(None)
    # A spawner controller produces the mobile actor named by
    # stripping the Spawner suffix; it is not an animal with its
    # own creature statistics, so it shares the actor's entries.
    for tech in list(all_tech):
        if tech.endswith("Spawner") and tech[: -len("Spawner")] in all_tech:
            tech_to_entries[tech].update(
                tech_to_entries[tech[: -len("Spawner")]]
            )
    names = {r["tech_type"]: r["name"] for r in recipe_list}
    warper_props = warper_properties(prefabs, code_dir) if want_sections else {}
    for tech in sorted(all_tech):
        if not tech_to_entries[tech]:
            key = "tech:" + tech
            tech_to_entries[tech].add(key)
            entries[key] = {"sections": [], "acquisition": [], "techtypes": []}
            category = recipe_by_tech.get(tech, {}).get("category", "Objects")
            if isinstance(category, list):
                category = " / ".join(category)
            extra.append(
                {
                    "id": key,
                    "title": names.get(tech, human(tech)),
                    "category": ["Object Reference", category],
                    "body": "",
                    "image": None,
                }
            )
        for key in tech_to_entries[tech]:
            entry = entries[key]
            entry["techtypes"].append(tech)
            if want_acquisition:
                entry["acquisition"].extend(routes.get(tech, []))
            if not want_sections:
                continue
            stats = {**info.get("by_tech", {}).get(tech, {})}
            if tech in ("Warper", "WarperSpawner"):
                # Item-data tech-info now carries Warper properties;
                # the dedicated Warper section below owns them here.
                for label in warper_props.get(tech, {}):
                    stats.pop(label, None)
                stats.pop("Object role", None)
            for entity in meta["types"]:
                if entity["tech"] == tech:
                    stats.update(info.get("by_entity", {}).get(entity["id"], {}))
            if stats:
                entry["sections"].append(
                    {
                        "title": tech + " – Item Statistics",
                        "rows": [
                            {
                                "label": k,
                                "value": str(v),
                                "source": "tech-info.json: " + tech,
                            }
                            for k, v in stats.items()
                        ],
                    }
                )
            data = td.get(tech, {})
            if data:
                rows = []
                for k, v in data.items():
                    if k in ("techType", "ingredients", "linkedItems", "processed"):
                        continue
                    rows.append(
                        {
                            "label": human(k),
                            "value": json.dumps(v, ensure_ascii=False)
                            if isinstance(v, (dict, list))
                            else str(v),
                            "source": "TechData: " + tech,
                        }
                    )
                if rows:
                    entry["sections"].append(
                        {"title": tech + " – Crafting and Equipment", "rows": rows}
                    )
            recipe = recipe_by_tech.get(tech)
            if recipe and recipe.get("ingredients"):
                lookup = {r["id"]: r["name"] for r in recipe_list}
                entry["sections"].append(
                    {
                        "title": tech + " – Crafting Cost",
                        "rows": [
                            {
                                "label": lookup.get(i["item"], i["item"]),
                                "value": str(i["quantity"]),
                                "source": "TechData.ingredients",
                            }
                            for i in recipe["ingredients"]
                        ],
                    }
                )
            pdata = prefabs.get("by_tech", {}).get(tech, {})
            entry["sections"].extend(pdata.get("sections", []))
            evidence = aggression_evidence(
                pdata.get("scalars", {}), pdata.get("documents", {})
            )
            if evidence:
                entry["aggression"] = merge_evidence(
                    [entry.get("aggression"), evidence]
                )
    # Ambiguous localized names resolve to nothing rather than guessing.
    localized_tech, ambiguous = {}, set()
    for r in recipe_list:
        name = r["name"].casefold()
        if name in localized_tech and localized_tech[name] != r["tech_type"]:
            ambiguous.add(name)
        localized_tech.setdefault(name, r["tech_type"])
    for name in ambiguous:
        localized_tech.pop(name, None)
    def event_method(event):
        # Event categories are display buckets; acquisition
        # methods keep the shorter honest names.
        return {
            "Story Goals": "Story",
            "Telepathy": "Contact",
            "Calls": "Contact",
            "World Events": "World Event",
        }.get(event.get("category", "Story Goals"), event.get("category", "Story Goals"))

    for event in event_list["events"] if want_acquisition else []:
        description = event_acquisition_description(event)
        for unlock in event.get("blueprint_unlocks", []):
            tech, mode = unlock.get("tech"), unlock.get("mode")
            for key in tech_to_entries.get(tech, []):
                entries[key]["acquisition"].append({
                    "method": (event_method(event) + " Blueprint") if mode == 1 else "PDA Locked Blueprint",
                    "description": description + ("" if mode == 1 else " Reveals the blueprint as locked in the PDA; does not unlock it or add fragment progress."),
                    "source": event.get("source", "events.json"),
                })
        for effect in event.get("effects", []):
            blueprint = re.fullmatch(r"(?:Unlock blueprint|Make blueprint available): (.+)\.", effect)
            if blueprint and not event.get("blueprint_unlocks"):
                tech = localized_tech.get(blueprint[1].casefold())
                if tech:
                    for key in tech_to_entries.get(tech, []):
                        entries[key]["acquisition"].append({
                            "method": event_method(event) + " Blueprint",
                            "description": description,
                            "source": event.get("source", "events.json"),
                        })
            match = re.fullmatch(r"Add (?:the )?PDA log entry (.+)\.|Add encyclopedia entry (.+)\.", effect)
            if match:
                # A PDA log effect names a log goal, which only
                # sometimes has an encyclopedia counterpart; an
                # encyclopedia effect names the entry directly.
                key = resolve_entry(
                    match[1] or match[2],
                    event.get("source", "events.json"),
                    pda_log=match[1] is not None,
                )
                if key:
                    entries[key]["acquisition"].append({
                        "method": "Authored PDA / Terminal" if "PDA log" in effect else event_method(event),
                        "description": description,
                        "source": event.get("source", "events.json"),
                    })
    # Authored placements recovered by the overlay extractor: data box
    # blueprint sites and PDA pickups naming their story log key.
    databox_counts = collections.Counter()
    for site in site_list if want_acquisition else []:
        props = site.get("properties", {}) if isinstance(site, dict) else {}
        if site.get("kind") == "DataBox" and props.get("TechType"):
            databox_counts[props["TechType"]] += 1
        if site.get("kind") == "PDA" and props.get("Story log key"):
            key = resolve_entry(props["Story log key"], "overlay-sites.json", pda_log=True)
            if key:
                entries[key]["acquisition"].append({
                    "method": "Authored PDA / Terminal",
                    "description": "Pick up the authored PDA at " + str(site.get("name", "a recorded site")) + ".",
                    "source": "overlay-sites.json",
                })
    for tech, count in databox_counts.items() if want_acquisition else []:
        for key in tech_to_entries.get(tech, []):
            entries[key]["acquisition"].append({
                "method": "Data Box",
                "description": f"Open a Data Box ({count} recorded site{'s' if count != 1 else ''}); a Data Box only spawns while this blueprint is unknown.",
                "source": "overlay-sites.json / DataboxSpawner",
            })
    # Literal script grants are discovered by Cecil, with their declaring method and IL location.
    code_grants = (
        read(code_dir / "encyclopedia-code.json", {}).get("grants", [])
        if want_acquisition
        else []
    )
    for grant in code_grants:
        key = resolve_entry(grant["entry"], grant.get("source", "encyclopedia-code.json"))
        if key:
            entries[key]["acquisition"].append({
                "method": "Game Script",
                "description": grant["method"],
                "source": grant["source"],
            })
    properties = warper_props
    for key in tech_to_entries.get("Warper", set()) | tech_to_entries.get(
        "WarperSpawner", set()
    ):
        if properties:
            entries[key]["sections"].append(
                {
                    "title": "Warper Actor and Spawner",
                    "rows": [
                        {
                            "label": k,
                            "value": v,
                            "source": "Warper prefab / WarperSpawner prefab / WarperMeleeAttack.GetBiteDamage",
                        }
                        for k, v in properties.items()
                    ],
                }
            )
    if want_sections:
        add_rules(entries, tech_to_entries, prefabs, code_dir)
    encyclopedia_ids = [e["id"] for e in doc["entries"]]
    for entry in entries.values():
        entry["techtypes"] = sorted(set(entry["techtypes"]))
        for key in ("sections", "acquisition"):
            seen = set()
            entry[key] = [
                r
                for r in entry[key]
                if not (
                    json.dumps(r, sort_keys=True) in seen
                    or seen.add(json.dumps(r, sort_keys=True))
                )
            ]
    # Coverage diagnostics over the encyclopedia entries themselves
    # (not the extra TechType reference records), so a reimport alone
    # shows whether routes moved and whether a missing method is an
    # extraction gap or a join gap. Identifiers and counts only.
    route_methods = collections.Counter()
    no_route_ids = []
    for entry_id in encyclopedia_ids:
        methods = {
            route["method"]
            for route in entries.get(entry_id, {}).get("acquisition", [])
        }
        route_methods.update(methods)
        if not methods:
            no_route_ids.append(entry_id)
    site_kinds = collections.Counter(
        site.get("kind", "") for site in site_list if isinstance(site, dict)
    )
    databox_sites = [
        site
        for site in site_list
        if isinstance(site, dict) and site.get("kind") == "DataBox"
    ]
    pda_sites = [
        site
        for site in site_list
        if isinstance(site, dict) and site.get("kind") == "PDA"
    ]
    return split_document({
        "schema_version": 1,
        "entries": entries,
        "extra_entries": extra,
        "provenance": {
            "method": "Selected game PDAData, TechData, EntTechData-prefab mapping, serialized prefab defaults, local decompilation and story goals.",
            "coverage": "Serialized defaults and discovered code rules are not a complete runtime simulation. Missing values or unlock routes are not guessed.",
            "acquisition_coverage": {
                "complete": False,
                "reason": "Authored PDA/terminal, Data Box, event, scanner, default blueprint, analysis, compound and literal script grants are joined, but placement, dynamic script grants and runtime conditions are not yet proven complete; no-route entries must stay visible.",
                "events": len(event_list["events"]),
                "overlay_sites": len(site_list),
                "overlay_site_kinds": dict(sorted(site_kinds.items())),
                "databox_sites": len(databox_sites),
                "databox_sites_with_tech": sum(
                    1
                    for site in databox_sites
                    if site.get("properties", {}).get("TechType")
                ),
                "databox_techs": sorted(databox_counts),
                "pda_sites": len(pda_sites),
                "pda_sites_with_key": sum(
                    1
                    for site in pda_sites
                    if site.get("properties", {}).get("Story log key")
                ),
                "code_grants": len(code_grants),
                "encyclopedia_entries": len(encyclopedia_ids),
                "encyclopedia_entries_with_route": len(encyclopedia_ids)
                - len(no_route_ids),
                "no_route_entry_ids": sorted(no_route_ids),
                "route_methods": dict(sorted(route_methods.items())),
                "unresolved_keys": sorted(unresolved),
                "unresolved_sources": {
                    key: sorted(sources)
                    for key, sources in sorted(unresolved.items())
                },
                "pda_log_only_keys": sorted(pda_log_only),
                "pda_log_only_sources": {
                    key: sorted(sources)
                    for key, sources in sorted(pda_log_only.items())
                },
            },
        },
    }, only)


def add_rules(entries, mapping, prefabs, code):
    def source(name):
        p = code / (name + ".cs")
        return p.read_text(encoding="utf-8-sig") if p.is_file() else ""

    def attach(tech, title, rows, notes=()):
        for key in mapping.get(tech, []):
            entries[key]["sections"].append(
                {
                    "title": title,
                    "rows": [
                        {"label": k, "value": str(v), "source": src}
                        for k, v, src in rows
                        if v is not None
                    ],
                    "notes": [{"text": text, "source": src} for text, src in notes],
                }
            )

    # Values are parsed from the selected build, not copied from the previously reviewed installation.
    warper = source("Warper")
    spawner = source("WarperSpawner")
    melee = source("WarperMeleeAttack")
    threshold = number(warper, "kAttackInfectionThreshold")
    out = number(warper, "warpOutDuration")
    rows = [
        ("Attack infection threshold", threshold, "Warper.kAttackInfectionThreshold"),
        ("Warp-out duration (s)", out, "Warper.warpOutDuration"),
    ]
    notes = []
    if "infectedAmount > 0.33f" in melee:
        notes.append(
            (
                "Melee requires infection strictly greater than the threshold. Vehicle attacks check the occupying player.",
                "WarperMeleeAttack.CanBite",
            )
        )
    if "attackDamage.Evaluate(time)" in melee:
        notes.append(
            (
                "Melee damage comes from the infection-dependent attackDamage curve, rather than the inherited biteDamage field.",
                "WarperMeleeAttack.GetBiteDamage",
            )
        )
    if "warper == null && Time.time > nextWarpTime" in spawner:
        notes.append(
            (
                "Each spawner maintains at most one live Warper; Update has no global population-count or infection check.",
                "WarperSpawner.Update",
            )
        )
    for field, label in [
        ("warpPause", "Initial spawn base delay (s)"),
        ("warpInterval", "Replacement base delay (s)"),
    ]:
        value = (
            prefabs.get("by_tech", {})
            .get("WarperSpawner", {})
            .get("scalars", {})
            .get("WarperSpawner", {})
            .get(field, number(spawner, field))
        )
        rows.append((label, value, "WarperSpawner." + field))
    jitter = re.search(r"Random.value \* ([\d.]+)f", spawner)
    if jitter:
        rows.append(
            (
                "Additional random spawn delay (s)",
                "0–" + jitter[1],
                "WarperSpawner.OnEnable / OnWarpOut",
            )
        )
    if "GetSpawnPosition" in spawner:
        radius = re.search(r"float num = ([\d.]+)f;", spawner)
        if radius:
            rows.append(
                ("Spawn offset radius (m)", radius[1], "WarperSpawner.GetSpawnPosition")
            )
    for tech in ("Warper", "WarperSpawner"):
        attach(tech, "Warper behaviour", rows, notes)
    # Every code formula is retained verbatim and labelled, rather than disguising code as a measured rate.
    for tech, typename in [
        ("SolarPanel", "SolarPanel"),
        ("ThermalPlant", "ThermalPlant"),
        ("BaseBioReactor", "BaseBioReactor"),
        ("BaseNuclearReactor", "BaseNuclearReactor"),
    ]:
        text = source(typename)
        rules = []
        for m in re.finditer(
            r"\b(?:private|public) const (?:float|int) (\w+) = ([^;]+);", text
        ):
            rules.append((human(m[1]), m[2], typename + "." + m[1]))
        for line in text.splitlines():
            line = line.strip()
            if re.match(r"float (?:amount|num) = ", line) and (
                "DayNightCycle" in line
                or "Mathf." in line
                or "GetRechargeScalar" in line
            ):
                rules.append(("Power formula", line, typename))
        attach(tech, "Power generation rules", rules)
    # Preserve the complete indexed hull-strength tables and depth expression. Per-piece totals
    # depend on cells/faces created by the builder, so a guessed one-value-per-TechType is unsafe.
    base = source("Base")
    hull = source("BaseHullStrength")
    rows = []
    for name in ("CellHullStrength", "FaceHullStrength"):
        match = re.search(
            r"float\[\] " + name + r" = new float\[\d+\]\s*\{([^}]+)\}", base, re.S
        )
        if match:
            enum_name = "CellType" if name.startswith("Cell") else "FaceType"
            enum = re.search(r"enum " + enum_name + r"[^\{]*\{([^}]+)\}", base, re.S)
            names = []
            if enum:
                for item in enum[1].split(","):
                    value = item.strip().split("=")[0].strip()
                    if value:
                        names.append(value)
            values = re.findall(r"-?[\d.]+f?", match[1])
            rows.extend(
                (
                    enum_name + ", " + (names[i] if i < len(names) else str(i)),
                    v.rstrip("f"),
                    "Base." + name,
                )
                for i, v in enumerate(values)
            )
    for name in ("InitialStrength", "CrushPeriod", "damagePerCrush"):
        rows.append((human(name), number(hull, name), "BaseHullStrength." + name))
    depth = re.search(
        r"(?:private|public) static float ApplyDepthScaling\([^)]*\)\s*\{(.*?)\n\t\}",
        base,
        re.S,
    )
    if depth:
        rows.append(
            ("Depth scaling rule", " ".join(depth[1].split()), "Base.ApplyDepthScaling")
        )
    for tech in mapping:
        if tech.startswith("Base"):
            attach(
                tech,
                "Base structural integrity",
                rows,
                [
                    (
                        "Contributions are calculated from the actual submerged cells and faces created by construction; glass and depth scaling are applied by Base.GetHullStrength.",
                        "Base.GetHullStrength / BaseHullStrength.OnPostRebuildGeometry",
                    )
                ],
            )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in [
        "encyclopedia",
        "pda",
        "enum",
        "tech-data",
        "prefab-data",
        "code",
        "output",
    ]:
        p.add_argument("--" + name, type=Path, required=False)
    for name in ["metadata", "tech-info", "recipes", "events", "overlay-sites"]:
        p.add_argument("--" + name, type=Path)
    p.add_argument("--only", choices=DETAILS_PARTS)
    p.add_argument("--split-from", type=Path)
    a = p.parse_args()
    if a.split_from:
        if not a.only or not a.output:
            p.error("--split-from needs --only and --output")
        document = json.loads(a.split_from.read_text(encoding="utf-8-sig"))
        a.output.parent.mkdir(parents=True, exist_ok=True)
        a.output.write_text(json.dumps(split_document(document, a.only), ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        return
    if not all((a.encyclopedia, a.pda, a.enum, a.tech_data, a.prefab_data, a.code, a.output)):
        p.error("encyclopedia, pda, enum, tech-data, prefab-data, code and output are required")
    status("Joining Encyclopedia statistics and unlock conditions", 0.05)
    doc = build(
        a.encyclopedia,
        a.pda,
        a.enum,
        a.tech_data,
        a.prefab_data,
        a.code,
        a.metadata,
        a.tech_info,
        a.recipes,
        a.events,
        a.overlay_sites,
        only=a.only,
    )
    status("Writing Encyclopedia reference data", 0.95)
    a.output.parent.mkdir(parents=True, exist_ok=True)
    a.output.write_text(
        json.dumps(doc, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(
        json.dumps(
            {
                "entries": len(doc["entries"]),
                "extra_entries": len(doc.get("extra_entries", [])),
            }
        )
    )


if __name__ == "__main__":
    main()
