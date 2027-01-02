#!/usr/bin/env python3
"""Extract planning rules from the selected installation; no bundled game tables."""

import argparse, json, re, hashlib
from pathlib import Path
from base_planner_rules import numeric, constant, depth_curve
from extract_encyclopedia_details import scanner_records
from dump_parse import numeric_scalar
from extract_recipes import jsonc
from import_status import status


def parse_bool(value):
    if isinstance(value, bool):
        return value
    return str(value).strip().casefold() in ("true", "1", "yes")


def curve(text, field):
    return depth_curve(
        [text.replace("AnimationCurve " + field + "\n", "AnimationCurve depthCurve\n")]
    )


PLANNING_PARTS = {
    "blueprint-rules": ("tech_ids", "names", "default_blueprints", "blueprints", "databox_sites_present", "source_enum_sha256"),
    "scanner-rules": ("scanner",),
    "temperature-rules": ("temperature",),
    "fuel-power-rules": ("fuels", "fuel_item_sizes", "reactor_rates", "day"),
}



def split_document(result, only):
    return {
        "schema_version": 1,
        **{field: result[field] for field in PLANNING_PARTS[only] if field in result},
    }


def scanner_targets(work, enum, ent_tech):
    """Scanner-room targets and the prefab entities registering them.

    ResourceTracker resolves overrideTechType first, else the
    CraftData tech (root TechTag, then EntTechData stem). The
    entity mapping matters: a large copper deposit's own tech is
    DrillableCopper, but its tracker override registers it as
    Copper, so exact-tech matching alone misses every deposit.
    Returns (sorted target techs, classId -> sorted target techs).
    Empty when prefab dumps are absent."""
    from extract_object_capabilities import dump as prefab_dump
    from dump_parse import dump_scalar
    targets = set()
    target_entities = {}
    if work is None or not Path(work).is_dir():
        return [], {}
    for root_name in ("poi-prefabs", "poi-targets", "capability-prefabs",
                      "ion-prefabs", "tech-prefabs"):
        root = Path(work) / root_name
        if not root.is_dir():
            continue
        for folder in sorted(root.iterdir()):
            if not folder.is_dir():
                continue
            components = prefab_dump(folder)
            if not components:
                continue
            trackers = [text for name, text, _ in components
                        if name == "ResourceTracker"]
            if not trackers:
                continue
            fallback = None
            for name, text, _ in components:
                if name == "TechTag":
                    tag = dump_scalar(text, "type", floats=False)
                    if isinstance(tag, int) and tag:
                        fallback = enum.get(tag)
                        break
            if not fallback or fallback == "None":
                fallback = ent_tech.get(folder.name)
            identifiers = {}
            for name, text, path in components:
                if name != "PrefabIdentifier":
                    continue
                class_id = dump_scalar(text, "classId", floats=False)
                if isinstance(class_id, str) and class_id:
                    identifiers[path.stem.rsplit("_#", 1)[-1]] = class_id
            for text in trackers:
                override = dump_scalar(text, "overrideTechType", floats=False)
                tech = (
                    enum.get(override)
                    if isinstance(override, int) and override
                    else fallback
                )
                if not tech or tech == "None":
                    continue
                targets.add(tech)
                reference = re.search(
                    r"PPtr<PrefabIdentifier> prefabIdentifier\s+"
                    r"int m_FileID = \d+\s+SInt64 m_PathID = (-?\d+)",
                    text,
                )
                class_id = (
                    identifiers.get(reference[1]) if reference else None
                )
                if class_id is None and len(identifiers) == 1:
                    class_id = next(iter(identifiers.values()))
                if class_id:
                    target_entities.setdefault(class_id, set()).add(tech)
    return sorted(targets), {
        class_id: sorted(techs)
        for class_id, techs in sorted(target_entities.items())
    }


def extract(evidence, dump, language, output, context=None, tech_data=None, only=None, work=None):
    def code(name):
        path = evidence / (name + ".cs")
        return path.read_text(encoding="utf-8-sig") if path.is_file() else ""

    enum = {
        int(n): name
        for name, n in re.findall(r"^\s*(\w+)\s*=\s*(\d+)", code("TechType"), re.M)
    }
    lang = jsonc(language)
    texts = {}
    for path in dump.rglob("*.txt"):
        key = path.name.split(" @")[0].split("_#")[0].removesuffix(".txt")
        texts.setdefault(key, []).append(path.read_text(encoding="utf-8-sig"))

    def document(name):
        return "\n".join(texts.get(name, []))

    def scalar(text, field):
        return numeric_scalar(text, field)

    status("Reading blueprint prerequisites and scan requirements", 0.1)
    selections = list(dump.rglob("selected-pda.json"))
    if selections:
        if len(selections) != 1:
            raise ValueError("Ambiguous selected current PDA data")
        pda = (selections[0].parent / "PDAData.txt").read_text(encoding="utf-8-sig")
    else:
        pda = document("PDAData")
    if not enum or not pda:
        raise ValueError(
            "Planning import requires TechType definitions and the PDAData component from the selected game."
        )

    def section(name):
        m = re.search(
            r"^\tList`1 " + name + r"\n(.*?)(?=^\t[^\t]|\Z)", pda, re.M | re.S
        )
        return m[1] if m else ""

    def tech(n):
        return enum.get(int(n), "")

    # Mirror the game's own validation (KnownTech.Initialize,
    # PDAScanner.Initialize, ValidateCompoundTech): None and unknown
    # TechTypes never become routes, a duplicate scanner key or
    # compound target keeps only its first record, fragment counts
    # clamp to the game's 1..30, and a compound entry whose
    # dependencies are all None is dropped. Records the game itself
    # discards must not rescue an entry in reachability.
    default = list(
        dict.fromkeys(
            name
            for name in (
                tech(n)
                for n in re.findall(r"SInt32 data = (\d+)", section("defaultTech"))
            )
            if name and name != "None"
        )
    )
    routes = {}

    def add(target, route):
        if target and target != "None" and target in enum.values():
            existing = routes.setdefault(target, [])
            if route not in existing:
                existing.append(route)

    seen_scan_keys = set()
    for scan in scanner_records(pda):
        key = tech(scan.get("key", 0))
        if not key or key == "None" or key in seen_scan_keys:
            continue
        seen_scan_keys.add(key)
        add(
            tech(scan.get("blueprint", 0)),
            dict(
                kind="scan",
                tech=tech(scan.get("key", 0)),
                count=min(30, max(1, int(scan.get("totalFragments", 1)))),
                seconds=float(scan.get("scanTime", 0)),
                is_fragment=parse_bool(scan.get("isFragment", "")),
                locked=parse_bool(scan.get("locked", "")),
                min_fragments=int(scan.get("minFragments", 0) or 0),
                max_fragments=int(scan.get("maxFragments", 0) or 0),
                destroy_after_scan=parse_bool(scan.get("destroyAfterScan", "")),
                encyclopedia=str(scan.get("encyclopedia", "")).strip('"') or None,
                unlock_story_goal=str(scan.get("unlockStoryGoal", "")).strip('"') or None,
            ),
        )
    for block in re.split(r"^\t{3}\[\d+\]\n", section("analysisTech"), flags=re.M)[1:]:
        trigger = re.search(r"SInt32 techType = (\d+)", block)
        unlock = re.search(
            r"List`1 unlockTechTypes\n(.*?)(?=\n\t{4}[^\t]|\Z)", block, re.S
        )
        if trigger and unlock and tech(trigger[1]) not in ("", "None"):
            # Analysis story goals are serialized StoryGoal
            # objects (string key), not string array items.
            goals = re.findall(r'string key = "([^"]+)"', block.split("storyGoals")[-1]) if "storyGoals" in block else []
            for n in re.findall(r"SInt32 data = (\d+)", unlock[1]):
                add(tech(n), dict(kind="analysis", tech=tech(trigger[1]), story_goals=goals))
    seen_compound = set()
    for block in re.split(r"^\t{3}\[\d+\]\n", section("compoundTech"), flags=re.M)[1:]:
        target = re.search(r"SInt32 techType = (\d+)", block)
        if not target:
            continue
        name = tech(target[1])
        requires = list(
            dict.fromkeys(
                required
                for required in (
                    tech(n) for n in re.findall(r"SInt32 data = (\d+)", block)
                )
                if required and required != "None"
            )
        )
        if not name or name == "None" or name in seen_compound or not requires:
            continue
        seen_compound.add(name)
        add(name, dict(kind="compound", requires=requires))
    # Context files live in different places depending on which
    # sections ran: overlay sites publish with the map section,
    # events with the events section. Search every context
    # directory per file so a fresh events.json in the build tree
    # cannot shadow the published overlay sites (or vice versa).
    contexts = [context] if isinstance(context, (str, Path)) else list(context or [])

    def context_file(name):
        for directory in contexts:
            candidate = Path(directory) / name
            if candidate.is_file():
                return candidate
        return None

    databox_sites_present = False
    if contexts and only in (None, "blueprint-rules"):
        sites = context_file("overlay-sites.json")
        databox_sites_present = sites is not None
        if sites:
            context_document = json.loads(sites.read_text(encoding="utf-8-sig"))
            for site in context_document.get("sites", []) if isinstance(context_document, dict) else []:
                if not isinstance(site, dict) or site.get("kind") != "DataBox":
                    continue
                properties = site.get("properties")
                target = properties.get("TechType") if isinstance(properties, dict) else None
                if target in enum.values() and site.get("id") is not None:
                    add(
                        target,
                        dict(
                            kind="location",
                            source="databox",
                            id=site["id"],
                            name=site.get("name"),
                            position=site.get("position_xyz"),
                        ),
                    )
        events = context_file("events.json")
        if events:
            context_document = json.loads(events.read_text(encoding="utf-8-sig"))
            # Effect text embeds the localized item name; invert the
            # language table, dropping ambiguous localized names.
            # Labels first: effect text was generated from the label,
            # so a label must win over a same-named deprecated tech
            # ("Bioreactor" is BaseBioReactor's label and also a
            # deprecated tech id, which used to make it ambiguous
            # and drop Lifepod 17's progress route). Tech self-names
            # only fill keys no label claims.
            localized = {}
            ambiguous = set()
            for tech_name in enum.values():
                label = lang.get(tech_name, tech_name)
                if label in localized and localized[label] != tech_name:
                    ambiguous.add(label)
                localized.setdefault(label, tech_name)
            for label in ambiguous:
                localized.pop(label, None)
            for tech_name in enum.values():
                if tech_name not in ambiguous:
                    localized.setdefault(tech_name, tech_name)
            for event in context_document.get("events", []) if isinstance(context_document, dict) else []:
                if not isinstance(event, dict) or not event.get("id"):
                    continue
                structured_techs = set()
                unlocks = event.get("blueprint_unlocks")
                for unlock in unlocks if isinstance(unlocks, list) else []:
                    if not isinstance(unlock, dict):
                        continue
                    target = unlock.get("tech")
                    mode = unlock.get("mode")
                    if target not in enum.values():
                        continue
                    if isinstance(mode, bool) or not isinstance(mode, int):
                        mode = None
                    structured_techs.add(target)
                    add(
                        target,
                        dict(
                            kind="event",
                            id=event["id"],
                            name=event.get("title"),
                            mode=mode,
                        ),
                    )
                # Parse effect text too: a structured unlock for one
                # tech must not suppress a second unlock that only
                # exists in the effect text. The same tech described
                # by both sources is one route, kept structured.
                effects = event.get("effects")
                for effect in effects if isinstance(effects, list) else []:
                    if not isinstance(effect, str):
                        continue
                    target = re.fullmatch(
                        r"(Unlock blueprint|Reveal locked blueprint in PDA|Add blueprint to PDA list|Make blueprint available|Add scanner blueprint progress/unlockable): (.+)\.",
                        effect,
                    )
                    if not target:
                        continue
                    tech_name = localized.get(target[2])
                    if tech_name and tech_name not in structured_techs:
                        add(
                            tech_name,
                            dict(
                                kind="event",
                                id=event["id"],
                                name=event.get("title"),
                                mode=1
                                if target[1] in ("Unlock blueprint", "Make blueprint available")
                                else 0,
                            ),
                        )
    scanner = code("MapRoomFunctionality")
    match = re.search(
        r"scanRange = Mathf.Min\(([^,]+),\s*([^+]+)\+.*?\*\s*([\d.]+)f\)", scanner
    )
    speed = re.search(
        r"scanInterval = Mathf.Max\(([^,]+),\s*([^\-]+)-.*?\*\s*([\d.]+)f\)", scanner
    )

    def values(match):
        return [numeric(v) for v in match.groups()] if match else None

    status("Reading fuel tables, biome temperatures and day/night rules", 0.45)
    fuels = {}
    fuel_item_sizes = {}
    if only in (None, "fuel-power-rules"):
        for name, kind in [
            ("BaseBioReactor", "bioreactor"),
            ("BaseNuclearReactor", "nuclear"),
        ]:
            text = code(name)
            table = re.search(r"Dictionary<TechType, float> charge\s*=.*?;\n", text, re.S)
            fuels[kind] = {
                t: float(v)
                for t, v in re.findall(
                    r"TechType\.(\w+),\s*([-\d.]+)f", table[0] if table else ""
                )
            }
        # Fuel item sizes from TechData: TechData.GetItemSize returns
        # its 1x1 default both when an entry carries no itemSize and
        # when the tech has no entry at all. Conflicting entries stay
        # unknown rather than assumed.
        if tech_data is not None and Path(tech_data).is_file():
            entries = jsonc(tech_data)
            entries = entries.get("entries", []) if isinstance(entries, dict) else []
            by_tech = {}
            conflicting = set()
            for entry in entries if isinstance(entries, list) else []:
                if not isinstance(entry, dict):
                    continue
                tech = enum.get(entry.get("techType")) if isinstance(entry.get("techType"), int) else entry.get("techType")
                if not isinstance(tech, str) or not tech:
                    continue
                if tech in by_tech and by_tech[tech] != entry:
                    conflicting.add(tech)
                    by_tech.pop(tech, None)
                elif tech not in conflicting:
                    by_tech[tech] = entry
            for table in fuels.values():
                for tech in table:
                    if tech in conflicting:
                        continue
                    entry = by_tech.get(tech)
                    if entry is None:
                        fuel_item_sizes[tech] = [1, 1]
                        continue
                    size = entry.get("itemSize")
                    if isinstance(size, dict):
                        x, y = size.get("x"), size.get("y")
                        if isinstance(x, (int, float)) and isinstance(y, (int, float)) and x >= 1 and y >= 1:
                            fuel_item_sizes[tech] = [int(x), int(y)]
                    elif size is None:
                        fuel_item_sizes[tech] = [1, 1]
    biome = {}
    for block in re.split(r"\n\t{3}\[\d+\]\n", document("WaterBiomeManager")):
        name = re.search(r'string name = ("[^"\n]*")', block)
        value = scalar(block, "temperature")
        if name and value is not None:
            biome[json.loads(name[1])] = value
    temperature = document("WaterTemperatureSimulation")
    day = document("DayNightCycle")
    heat = re.search(
        r"Mathf.Clamp\(([-\d.]+)f - magnitude,\s*([-\d.]+)f,\s*([-\d.]+)f\)",
        code("WaterTemperatureSimulation"),
    )
    slots = re.search(
        r"GameObject\[\] upgradeSlots\s+Array Array\s+int size = (\d+)",
        document("MapRoomFunctionality"),
    )
    scanner_target_list, scanner_target_entities = (
        scanner_targets(
            work, enum,
            __import__("extract_object_capabilities").ent_tech_map(
                (evidence / "EntTechData.txt").read_text(encoding="utf-8-sig")
                if (evidence / "EntTechData.txt").is_file() else "",
                enum,
            ),
        )
        if only in (None, "scanner-rules") else ([], {})
    )
    result = dict(
        schema_version=1,
        tech_ids={name: n for n, name in enum.items()},
        names={name: lang.get(name, name) for name in enum.values()},
        default_blueprints=default,
        blueprints=routes,
        # False when no overlay-sites context was available, so
        # databox routes may be missing rather than absent; the
        # reachability classifier treats that as incomplete
        # evidence and hides nothing on it.
        databox_sites_present=databox_sites_present,
        scanner=dict(
            range=values(match),
            interval=values(speed),
            upgrade_slots=int(slots[1]) if slots else None,
            targets=scanner_target_list,
            target_entities=scanner_target_entities,
        ),
        fuels=fuels,
        fuel_item_sizes=fuel_item_sizes,
        reactor_rates={
            kind: constant(code(name), "powerPerSecond")
            for kind, name in [
                ("bioreactor", "BaseBioReactor"),
                ("nuclear", "BaseNuclearReactor"),
            ]
        },
        day=dict(
            seconds=constant(code("DayNightCycle"), "kDayLengthSeconds") or constant(code("DayNightCycle"), "dayLengthSeconds"),
            sunrise=scalar(day, "sunRiseTime"),
            sunset=scalar(day, "sunSetTime"),
        ),
        temperature=dict(
            biomes=biome,
            depth=curve(temperature, "depthModifier"),
            day=curve(temperature, "dayNightModifier"),
            day_depth=curve(temperature, "dayNightDepthMultiplier"),
            noise_amplitude=scalar(temperature, "perlinAmplitude"),
            heat=values(heat),
        ),
        source_enum_sha256=hashlib.sha256(
            (evidence / "TechType.cs").read_bytes()
        ).hexdigest(),
    )
    if only is not None:
        result = split_document(result, only)
    # Missing serialized rules are explicit; never invent temperatures or curve values.
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(
        json.dumps(result, ensure_ascii=False, indent=2, allow_nan=False) + "\n",
        encoding="utf-8",
    )
    status("Planning rules ready", 1.0)
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("evidence", "dump", "language", "output"):
        p.add_argument("--" + name, type=Path, required=False)
    p.add_argument("--context", type=Path, action="append")
    p.add_argument("--tech-data", type=Path)
    p.add_argument("--work", type=Path)
    p.add_argument("--only", choices=sorted(PLANNING_PARTS))
    p.add_argument("--split-from", type=Path)
    a = p.parse_args()
    if a.split_from:
        if not a.only or not a.output:
            p.error("--split-from needs --only and --output")
        result = json.loads(a.split_from.read_text(encoding="utf-8-sig"))
        a.output.parent.mkdir(parents=True, exist_ok=True)
        a.output.write_text(
            json.dumps(split_document(result, a.only), ensure_ascii=False, indent=2, allow_nan=False) + "\n",
            encoding="utf-8",
        )
        return
    if not all((a.evidence, a.dump, a.language, a.output)):
        p.error("--evidence, --dump, --language and --output are required")
    extract(a.evidence, a.dump, a.language, a.output, a.context, a.tech_data, only=a.only, work=a.work)


if __name__ == "__main__":
    main()
