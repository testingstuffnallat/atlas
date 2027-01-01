"""Build offline object statistics from AssetStudio dumps and local game tables.

Run from the Atlas project folder after dumping relevant prefab bundles to
work/tech-prefabs/<prefab stem> with AssetStudio -m dump -t monoBehaviour
--assembly-folder <game>/Managed --export-asset-list xml. Dump drillables with
--load-all to work/tech-drillables/<stem>. PDAData is in work/main-scene.
These are serialized prefab defaults, not live-save current statistics.
"""

from pathlib import Path
from game_layout import game_root, find_bundle
import json, re, sys, hashlib
from breakable_resource import breakable_yield_ids, parse_breakable_resource
from tech_fragment import dump_components, parse_tech_fragment, structured_record
from dump_parse import dump_scalar, goid, strip_json_comments
from tech_sizes import (
    container_size,
    enum_names,
    enum_value,
    item_size,
    merge_container_sizes,
)

BASE = Path(__file__).resolve().parents[1]
ROOT = BASE


def scalar(text, key):
    return dump_scalar(text, key, floats=True)


META = json.loads((BASE / "data/metadata.json").read_text(encoding="utf-8-sig"))
GAME = game_root()
ENUM = {
    int(n): s
    for s, n in re.findall(
        r"^\s*(\w+)\s*=\s*(\d+)",
        (BASE / "evidence/TechType.cs").read_text(encoding="utf-8-sig"),
        re.M,
    )
}
IDS = {v: k for k, v in ENUM.items()}




LANG = json.loads(
    strip_json_comments(
        (GAME / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json").read_text(
            encoding="utf-8-sig"
        )
    ),
    strict=False,
)


def name(v):
    return LANG.get(ENUM.get(int(v), str(v)), ENUM.get(int(v), str(v)))




# Collect repeated extracted values without replacing evidence already recorded for a property.
def add(d, k, v):
    if v is None:
        return
    if isinstance(v, float):
        v = float(f"{v:.6g}")
    if isinstance(v, bool):
        v = "Yes" if v else "No"
    v = str(v)
    if not v.strip():
        return  # Missing serialized lists are unknown, not a blank property row.
    if k not in d:
        d[k] = v
    elif v not in d[k].split(" / "):
        d[k] += " / " + v


BYTECH = {}
BYENTITY = {}
CONTAINER_SIZES_BY_TECH = {}
EVIDENCE = {}
used = set()
# Scanner mapping is serialized PDAData, not a guessed default.
pda = ROOT / "work/main-scene/PDAData.txt"
used.add(pda)
s = pda.read_text(encoding="utf-8-sig")
section = s.split("\tList`1 scanner\n")[1].split("\n\tList`1 ")[0]
for block in re.split(r"\n\t\t\t\[\d+\]\n", section)[1:]:
    vals = {k: v for k, v in re.findall(r"^\t\t\t\t\w+ (\w+) = (.*)$", block, re.M)}
    tech = ENUM[int(vals["key"])]
    d = BYTECH.setdefault(tech, {})
    add(d, "Scan time (s)", float(vals["scanTime"]))
    # Every scanner definition joins key/blueprint/encyclopedia;
    # isFragment only marks fragment objects. PDAScanner.Initialize
    # clamps totalFragments to 1..30.
    blueprint = int(vals.get("blueprint", 0) or 0)
    if blueprint and ENUM.get(blueprint) not in (None, "None"):
        total = max(1, min(30, int(vals.get("totalFragments", 1) or 1)))
        add(d, "Blueprint unlocked", name(blueprint))
        if vals["isFragment"] == "True":
            add(d, "Fragments to unlock", total)
        elif total > 1:
            add(d, "Scans to unlock", total)
    if vals.get("locked") == "True":
        add(d, "Listed Locked in PDA", True)
    if vals.get("destroyAfterScan") == "True":
        add(d, "Destroyed after scan", True)
    if vals.get("encyclopedia", '""') != '""':
        add(d, "Encyclopedia entry", json.loads(vals["encyclopedia"]))
# HarvestType ordinals from schema evidence when present; the
# fallback labels are the established SN/BZ enum order.
def _harvest_labels():
    labels = {
        1: "Break",
        2: "Pick",
        3: "Damage while alive",
        4: "Damage when dead",
        5: "Click",
    }
    evidence = BASE / "evidence/HarvestType.cs"
    if evidence.is_file():
        members = {
            int(n): name
            for name, n in re.findall(
                r"^\s*(\w+)\s*=\s*(\d+)", evidence.read_text(encoding="utf-8-sig"), re.M
            )
        }
        pretty = {
            "Break": "Break",
            "Pick": "Pick",
            "DamageAlive": "Damage while alive",
            "DamageDead": "Damage when dead",
            "Click": "Click",
        }
        for ordinal, member in members.items():
            labels[ordinal] = pretty.get(member, re.sub(r"(?<=[a-z])(?=[A-Z])", " ", member))
    return labels


HARVEST_LABELS = _harvest_labels()


def _enum_evidence(name):
    path = BASE / f"evidence/{name}.cs"
    if path.is_file():
        used.add(path)
        return enum_names(path.read_text(encoding="utf-8-sig"))
    return {}


# EquipmentType/QuickSlotType ordinals from schema evidence when
# present; without it the raw TechData values are emitted.
EQUIPMENT_TYPE_NAMES = _enum_evidence("EquipmentType")
SLOT_TYPE_NAMES = _enum_evidence("QuickSlotType")
# TechData explicitly provided non-default properties.
p = ROOT / "work/inspection/textassets/TechData.txt"
used.add(p)
s = p.read_text(encoding="utf-8-sig")
s = re.sub(
    r'"(?:\\.|[^"\\])*"|//[^\n]*|/\*[\s\S]*?\*/',
    lambda m: "" if m[0].startswith(("//", "/*")) else m[0],
    s,
)
techdata = json.loads(s, strict=False)["entries"]
for e in techdata:
    tech = ENUM.get(e["techType"])
    d = BYTECH.setdefault(tech, {})
    for key, label in [
        ("maxCharge", "Energy capacity"),
        ("charge", "Starting charge"),
        # TechData energyCost is read only by Vehicle quick-slot
        # tool drain; station crafting charges a flat 5 energy.
        ("energyCost", "Vehicle tool energy cost"),
        ("craftTime", "Craft time (s)"),
        ("harvestFinalCutBonus", "Final harvest bonus"),
        ("bioReactorCharge", "Bioreactor energy"),
        ("itemSize", "Inventory size"),
    ]:
        if key in e:
            v = e[key]
            if key == "craftTime":
                # GhostCrafter duration is max(2.7s, craftTime)
                # plus 0.1s; the raw TechData value understates it.
                v = max(2.7, float(v)) + 0.1
            if key == "itemSize":
                width, height = item_size(e)
                v = f"{width} × {height}"
            add(d, label, v)
    if e.get("harvestOutput", 0):
        add(d, "Harvest output", name(e["harvestOutput"]))
    if e.get("harvestType"):
        add(d, "Harvest method", HARVEST_LABELS.get(e["harvestType"], str(e["harvestType"])))
    if tech:
        # Normalised numeric fields for Inspect. Every TechData
        # entry gets an item_size (per-axis default 1, the game's
        # own default); equipment/slot types stay absent for the
        # None default. Enum names come from schema evidence;
        # unknown ordinals keep their raw value.
        d["item_size"] = item_size(e)
        equipment = enum_value(e.get("equipmentType"), EQUIPMENT_TYPE_NAMES)
        if equipment is not None:
            d["equipment_type"] = equipment
        slot = enum_value(e.get("slotType"), SLOT_TYPE_NAMES)
        if slot is not None:
            d["slot_type"] = slot
STATS = {
    "daysToGrow": "Alien containment growth (game days)",
    "canBreed": "Can breed in containment",
    "isPickupableOutside": "Pickupable outside containment",
    "damageAmount": "Damage amount",
    "damageOnPickup": "Damage on pickup",
    "damageOnKill": "Damage on kill",
    "damageChance": "Damage chance parameter",
    "bleederDamage": "Bleeder damage",
    "leechDamage": "Leech damage",
    "swatAttackDamage": "Swat attack damage",
    "shoveAttackDamage": "Shove attack damage",
    "fireDamage": "Fire damage",
    "exosuitDamagePerSecond": "Prawn damage per second",
    "exosuitDamageInterval": "Prawn damage interval (s)",
    "cinematicAttackAdditionalDamage": "Additional cinematic attack damage",
    "seamothDamage": "Seamoth damage",
    "seamothDamagePerSecond": "Seamoth damage per second",
    "electricalDamage": "Electrical damage",
    "electricalDamageInterval": "Electrical damage interval (s)",
    "damageInterval": "Damage interval (s)",
    "biteDamage": "Bite damage",
    "biteInterval": "Bite interval (s)",
    "damage": "Damage",
    "damagePerSecond": "Damage per second",
    "playerDamage": "Player damage",
    "vehicleDamage": "Vehicle damage",
    "cyclopsDamage": "Cyclops damage",
    "attackDamage": "Attack damage",
    "damageToPlayer": "Damage to player",
    "damageToSeamoth": "Damage to Seamoth",
    "damageToExosuit": "Damage to Prawn suit",
    "attackInterval": "Attack interval (s)",
    "attackRange": "Attack range",
    "maxRange": "Maximum range",
    "range": "Range",
    "maxSpeed": "Maximum speed",
    "swimSpeed": "Swim speed",
    "swimVelocity": "Swim velocity",
    "foodValue": "Food value",
    "waterValue": "Water value",
    "stomachVolume": "Stomach volume",
    "decomposes": "Food decomposes",
    "despawnDelay": "Despawn delay (s)",
    "oxygenCapacity": "Oxygen capacity",
    "maxOxygen": "Maximum oxygen",
    "daysBeforeHatching": "Hatching time (game days)",
    "growthDuration": "Growth duration (s)",
    "spawnInterval": "Spawn interval (s)",
    "fruitSpawnInterval": "Fruit spawn interval (s)",
    "wpPieceCapacity": "Alien containment capacity",
    "maxPlants": "Maximum plants",
    "capacity": "Capacity",
    "minDamage": "Minimum damage",
    "maxDamage": "Maximum damage",
    "radius": "Radius",
    "damageRadius": "Damage radius",
    "attackRadius": "Attack radius",
    "aggressiveRange": "Aggression range",
    "regenerationRate": "Regeneration rate",
    "maxCharge": "Maximum charge",
    # Prefab energyCost fields are tool use costs (for example
    # DiveReel, StasisRifle), never a crafting charge.
    "energyCost": "Tool energy cost",
    "eatEnergy": "Bioreactor energy",
}
FRAGMENT_RECORDS = []
FRAGMENT_UNSCANNED = []
FRAGMENT_PARSE_FAILURES = []
FRAGMENT_HOSTS_SCANNED = 0
_dump_cache = {}
for entity in META["types"]:
    stem = Path(entity["prefab"]).stem.lower()
    # --load-all poi dumps win over monoBehaviour capability dumps
    # (in a serial import a stem had only one of them; concurrent
    # preparation can produce both), then placeholder, drillable
    # and ion dumps.
    folder = next(
        (
            candidate
            for family in (
                "poi-prefabs",
                "poi-targets",
                "capability-prefabs",
                "placeholder-prefabs",
                # Drillable --load-all dumps carry the Drillable
                # component itself when no capability dump exists;
                # without this, deposits (including both empty-TechType
                # kyanite prefabs) recorded no yield at all.
                "tech-drillables",
                "ion-prefabs",
            )
            if (candidate := ROOT / "work" / family / stem).is_dir()
            and (
                (candidate / "assets.xml").exists()
                or (candidate / "asset-index.json").exists()
            )
        ),
        None,
    )
    if folder is None:
        # No dump means this host was not scanned for fragment
        # placeholders; coverage stays incomplete rather than
        # silently treating the host as fragment-free.
        FRAGMENT_UNSCANNED.append(entity["id"])
        continue
    if folder not in _dump_cache:
        _dump_cache[folder] = dump_components(folder)
    components, unresolved, indexed = _dump_cache[folder]
    if not indexed:
        FRAGMENT_UNSCANNED.append(entity["id"])
        continue
    host_failures = 0
    if "TechFragment" in unresolved:
        host_failures += 1
        FRAGMENT_PARSE_FAILURES.append(
            {"host": entity["id"], "detail": "TechFragment dump file unresolved"}
        )
    # Full prefab dumps also contain JSON MonoScript/native objects
    # with matching names; only a TechFragment JSON document is a
    # component record here.
    parsed = [
        (cname, path, text, ident)
        for cname, ident, path, text in components
        if cname == "TechFragment" or not text.lstrip().startswith("{")
    ]
    lookup = {
        int(ident): cname
        for cname, ident, _path, _text in components
        if str(ident).lstrip("-").isdigit()
    }
    rootids = {
        goid(s)
        for cname, _p, s, _ident in parsed
        if cname == "TechTag" and scalar(s, "type") == IDS.get(entity["tech"])
    }
    info = {}
    raw = {}
    entity_container_sizes = []
    # Resolve LiveMixin.data pointers so child and unrelated health assets are not confused.
    for cname, p, s, _ident in parsed:
        if cname == "LiveMixin" and (not rootids or goid(s) in rootids):
            m = re.search(
                r"PPtr<LiveMixinData> data\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = (-?\d+)",
                s,
            )
            if m and int(m[1]) in lookup:
                assetname = lookup[int(m[1])]
                for _dcname, dp, ds, _dident in parsed:
                    if (
                        scalar(ds, "m_Name") == assetname
                        and scalar(ds, "maxHealth") is not None
                    ):
                        for k, label in [
                            ("maxHealth", "Health"),
                            ("knifeable", "Can be knifed"),
                            ("weldable", "Repairable"),
                            ("destroyOnDeath", "Removed on death"),
                        ]:
                            add(info, label, scalar(ds, k))
                        used.add(dp)
                        raw[dp.name] = {"maxHealth": scalar(ds, "maxHealth")}
        # Numeric gameplay settings, explicitly labelled as serialized component values.
        if (
            any(
                k.lower().find("damage") >= 0 and scalar(s, k) is not None
                for k in STATS
            )
            or cname
            in (
                "Eatable",
                "Oxygen",
                "Battery",
                "GrowingPlant",
                "CreatureEgg",
                "FruitPlant",
                "Plantable",
            )
            or any(
                x in cname
                for x in ("Attack", "Damage", "SwimBehaviour", "WaterParkCreatureData")
            )
        ):
            values = {k: scalar(s, k) for k in STATS if scalar(s, k) is not None}
            for k, v in values.items():
                add(
                    info,
                    STATS[k]
                    if cname
                    in (
                        "Eatable",
                        "Oxygen",
                        "Battery",
                        "GrowingPlant",
                        "CreatureEgg",
                        "FruitPlant",
                        "Plantable",
                    )
                    or k in ("biteDamage", "biteInterval")
                    else f"{cname}, {STATS[k]}",
                    v,
                )
            if values:
                used.add(p)
                raw[p.name] = values
        if cname == "CreatureEgg" and scalar(s, "creatureType") is not None:
            add(info, "Hatches into", name(scalar(s, "creatureType")))
        if cname == "BreakableResource":
            # Full prefabList plus default; flattened scalars would
            # keep only the first entry and lose later yields.
            breakable = parse_breakable_resource(s)
            if breakable:
                drops = breakable["drops"]
                unknown = (
                    any(t == 0 for t, _c in drops)
                    or breakable["default"] == 0
                    or any(c is None for _t, c in drops)
                )
                possible = [name(t) for t in breakable_yield_ids(parsed)]
                if unknown:
                    possible.append("Unknown")
                add(info, "Possible drops", ", ".join(possible))
                # An unknown entry or fallback consumes chance mass;
                # emitting parameters without it would redistribute
                # that mass to known yields, so the expected yield
                # stays unknown instead.
                if not unknown:
                    parameters = "; ".join(
                        f"{name(t)}: {c:g}" for t, c in drops
                    )
                    if breakable["default"]:
                        parameters += (
                            ("; " if parameters else "")
                            + "fallback: "
                            + name(breakable["default"])
                        )
                    add(info, "Drop chance parameters", parameters)
                add(
                    info,
                    "Drop rule",
                    "Ordered PlayerEntropy chance tests; fallback if none succeeds",
                )
                add(info, "Drop rolls", breakable["num_chances"])
                add(info, "Hits to break", breakable["hits_to_break"])
                used.add(p)
                raw[p.name] = {
                    "drops": drops,
                    "fallback": breakable["default"],
                }
        if cname == "TechFragment":
            # The placeholder becomes one rolled TechType; exact
            # TechType names avoid localized-name ambiguity, and an
            # unknown outcome stays explicit. The structured record
            # is the placement evidence; the display string is for
            # readers and joins repeated components, so it cannot
            # carry per-component order on its own.
            fragment = parse_tech_fragment(s)
            record = structured_record(entity["id"], fragment, ENUM)
            if record is None:
                host_failures += 1
                FRAGMENT_PARSE_FAILURES.append(
                    {
                        "host": entity["id"],
                        "detail": "TechFragment component did not parse",
                    }
                )
            else:
                FRAGMENT_RECORDS.append(record)
                def tech_name(t):
                    return ENUM.get(t, "Unknown") if t else "Unknown"
                parts = [
                    f"{tech_name(t)}: {c:g}" for t, c in fragment["rolls"]
                ]
                if fragment["default"] is not None:
                    parts.append("fallback: " + tech_name(fragment["default"]))
                if parts:
                    add(info, "Random tech parameters", "; ".join(parts))
                add(
                    info,
                    "Random tech rule",
                    "Ordered chance tests; fallback if none succeeds",
                )
                used.add(p)
                raw[p.name] = {
                    "rolls": fragment["rolls"],
                    "fallback": fragment["default"],
                }
        if cname == "Drillable":
            from drillable_rules import drillable_fields

            fields, evidence = drillable_fields(
                s, ROOT / "work/tech-drillables" / stem, name
            )
            for key, value in fields.items():
                add(info, key, value)
            used.add(p)
            raw[p.name] = evidence
        if cname in ("StorageContainer", "SeamothStorageContainer"):
            # Serialized width/height are the container grid.
            # Child hosts count too: Cyclops/lifepod built-in
            # lockers live inside the vehicle prefab. Code-built
            # containers (player, bioreactor, time capsule,
            # Prawn) have no such scalars and stay absent here.
            size = container_size(scalar(s, "width"), scalar(s, "height"))
            if size is not None:
                entity_container_sizes.append(size)
                if entity.get("tech"):
                    CONTAINER_SIZES_BY_TECH.setdefault(
                        entity["tech"], []
                    ).append(size)
                used.add(p)
                raw[p.name] = {"width": size[0], "height": size[1]}

    merged = merge_container_sizes(entity_container_sizes)
    if merged:
        info[merged[0]] = merged[1]
    if not host_failures:
        FRAGMENT_HOSTS_SCANNED += 1
    if info:
        BYENTITY[entity["id"]] = info
        EVIDENCE[entity["id"]] = {"prefab": entity["prefab"], "component_values": raw}
for tech, sizes in CONTAINER_SIZES_BY_TECH.items():
    merged = merge_container_sizes(sizes)
    if merged:
        BYTECH.setdefault(tech, {})[merged[0]] = merged[1]
BYTECH = {k: v for k, v in BYTECH.items() if v and k}
manifest = {
    str(p.relative_to(ROOT)): hashlib.sha256(p.read_bytes()).hexdigest()
    for p in sorted(used)
}
fragment_coverage_complete = (
    not FRAGMENT_UNSCANNED
    and not FRAGMENT_PARSE_FAILURES
    and FRAGMENT_HOSTS_SCANNED == len(META["types"])
)
if not fragment_coverage_complete:
    print(
        "Fragment placement coverage incomplete: "
        f"{FRAGMENT_HOSTS_SCANNED}/{len(META['types'])} hosts scanned, "
        f"{len(FRAGMENT_UNSCANNED)} without a dump, "
        f"{len(FRAGMENT_PARSE_FAILURES)} TechFragment parse failure(s); "
        "classification by absence stays off until a complete reimport",
        file=sys.stderr,
    )
result = {
    "by_entity": BYENTITY,
    "by_tech": BYTECH,
    # Structured TechFragment placement evidence, one record per
    # component per host entity. coverage_complete is true only
    # when every metadata host dump was scanned and every
    # TechFragment component parsed; an unknown outcome parsed as
    # unknown still counts, it just proves no placement.
    "fragment_placements": {
        "coverage_complete": fragment_coverage_complete,
        "hosts_total": len(META["types"]),
        "hosts_scanned": FRAGMENT_HOSTS_SCANNED,
        "unscanned_count": len(FRAGMENT_UNSCANNED),
        "unscanned_hosts": FRAGMENT_UNSCANNED[:50],
        "parse_failures": FRAGMENT_PARSE_FAILURES[:50],
        "records": FRAGMENT_RECORDS,
    },
    "provenance": {
        "method": "Local game AssetStudio MonoBehaviour dumps with supplied Managed assemblies; PDAData scanner table and TechData text table. No web data.",
        "limits": [
            "Serialized prefab defaults, not live-save state. Damage can be modified by target, difficulty, scripted attacks or runtime conditions.",
            "Some bundles lack local health-data references; unknown values are omitted.",
            "Outcrop chance parameters are sequential PlayerEntropy tests, not independent normalized drop percentages.",
            "Deposit totals use exported mesh-piece count and integer Random.Range upper-exclusive bounds; resource spawn restrictions may reduce actual collected yield.",
            "Generic qualified component settings retain their game field meaning. Nested attack components may be included.",
            "fragment_placements records are serialized TechFragment rolls per host prefab; coverage_complete requires every host dump scanned and every such component parsed, and an unknown outcome is explicit rather than dropped.",
            "item_size is normalised per TechData entry with the game's 1-cell per-axis default; equipment_type/slot_type are enum names from schema evidence, raw ordinals when evidence is unavailable, and absent for the None default. container_size comes from serialized StorageContainer/SeamothStorageContainer width/height; code-built containers have no entry.",
        ],
    },
}
(BASE / "data/tech-info.json").write_text(
    json.dumps(result, indent=2) + "\n", encoding="utf-8"
)
bundle_map = json.loads(
    (ROOT / "work/tech-bundles.json").read_text(encoding="utf-8-sig")
)
relevant = {
    Path(e["prefab"]).stem.lower() for e in META["types"] if e["id"] in BYENTITY
}
paths = {Path(bundle_map[stem]) for stem in relevant if stem in bundle_map}
paths.update(
    [
        GAME / "Managed/Assembly-CSharp.dll",
        GAME / "resources.assets",
        find_bundle(GAME, "main.unity_"),
    ]
)
counts = {
    "entities": len(BYENTITY),
    "tech_types": len(BYTECH),
    "source_dumps": len(manifest),
    "selected_prefab_bundles": len(bundle_map),
    "properties": sum(map(len, BYENTITY.values())) + sum(map(len, BYTECH.values())),
    "health_records": sum("Health" in v for v in BYENTITY.values()),
    "deposit_records": sum("Whole deposit yield" in v for v in BYENTITY.values()),
    "outcrop_records": sum("Possible drops" in v for v in BYENTITY.values()),
    "scanner_records": sum("Scan time (s)" in v for v in BYTECH.values()),
    "fragment_records": len(FRAGMENT_RECORDS),
    "fragment_hosts_scanned": FRAGMENT_HOSTS_SCANNED,
}
game_hashes = {
    str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(paths)
}
(BASE / "evidence/tech-info-extraction.json").write_text(
    json.dumps(
        {
            "counts": counts,
            "sources_sha256": manifest,
            "game_sources_sha256": game_hashes,
            "entities": EVIDENCE,
        },
        indent=2,
    )
    + "\n",
    encoding="utf-8",
)
print(
    "Entities",
    len(BYENTITY),
    "TechTypes",
    len(BYTECH),
    "properties",
    sum(map(len, BYENTITY.values())) + sum(map(len, BYTECH.values())),
)
for tech in (
    "Peeper",
    "Stalker",
    "LimestoneChunk",
    "SandstoneChunk",
    "DrillableTitanium",
):
    e = next((e for e in META["types"] if e["tech"] == tech), None)
    if e is not None:
        print(tech, BYTECH.get(tech), BYENTITY.get(e["id"]))
