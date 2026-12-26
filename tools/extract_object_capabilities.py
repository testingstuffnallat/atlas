"""Derive filter capabilities from local prefab components and PDA scanner data.

Run prepare_object_capabilities.py first. Missing prefab coverage is represented
by null, never a guessed negative. Pickupable describes the prefab's serialized
root Pickupable state, not save/runtime inventory or scripted conditions.
"""

from pathlib import Path
from game_layout import game_root, bundle_dir, find_bundle, dotnet
import json, re, collections, hashlib, xml.etree.ElementTree as ET
from build_catalog import category
from dump_parse import dump_scalar

BASE = Path(__file__).resolve().parents[1]
ROOT = BASE


def scalar(text, key):
    return dump_scalar(text, key, floats=False)




def ent_tech_map(text, enum):
    """Prefab stem -> TechType name from EntTechData.

    This is the game's own fallback identity: CraftData caches
    entClassTechTable[classId] from the prefab filename stem through
    EntTechData, and GetTechType returns it when no TechTag answers.
    Keys are exact stems and a later entry wins, as in the game.
    """
    result = {}
    for stem, value in re.findall(
        r'string prefabName = "([^"]+)"\s+SInt32 techType = (\d+)', text
    ):
        tech = enum.get(int(value))
        if tech and tech != "None":
            result[stem] = tech
    return result


def goid(text):
    m = re.search(
        r"PPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = (-?\d+)",
        text,
    )
    return int(m[1]) if m else None


def dump(folder):
    if not (folder / "assets.xml").exists():
        return None
    files = list(folder.rglob("*.txt"))
    by_name = collections.defaultdict(list)
    for p in files:
        by_name[p.stem.split("_#")[0]].append(p)
    components = []
    for entry in ET.parse(folder / "assets.xml").getroot():
        if entry.findtext("Type") != "MonoBehaviour":
            continue
        name = entry.findtext("Name")
        pid = entry.findtext("PathID")
        path = folder / (pid + ".txt")
        if not path.exists():
            candidates = by_name.get(name, [])
            path = next((p for p in candidates if p.stem == name + "_#" + pid), None)
            if path is None and len(candidates) == 1:
                path = candidates[0]
        if path is not None and path.exists():
            components.append(
                (name, path.read_text(errors="replace", encoding="utf-8-sig"), path)
            )
    return components


# Derive capabilities from components and scanner records; absent evidence is not a positive match.
def classify(entity, components, hierarchy, scanner, enum=None, ent_tech=""):
    """Actual root pickup defaults plus overlapping browsing classifications."""
    props = {k: None for k in ["Pickupable", "Scannable", "Interactive", "Item"]}
    roots = set()
    for name, text, path in components or []:
        if name == "PrefabIdentifier" and scalar(text, "classId") == entity["id"]:
            roots.add(goid(text))
    # Component coverage can establish root absence only after identifying this prefab.
    known = bool(roots)
    enabled = [
        (name, text, path)
        for name, text, path in components or []
        if scalar(text, "m_Enabled") != 0
    ]
    root_components = [
        (name, text, path) for name, text, path in enabled if goid(text) in roots
    ]
    pickup = [
        text for name, text, path in root_components if name in hierarchy["Pickupable"]
    ]
    if known:
        props["Item"] = bool(pickup)
        props["Pickupable"] = any(
            scalar(text, "isPickupable") is True for text in pickup
        )
        props["Interactive"] = any(
            name in hierarchy["IHandTarget"] for name, text, path in enabled
        )
    tech = entity["tech"]
    if not tech and enum is not None:
        # CraftData.GetTechType reads a root TechTag whether or not
        # the component is enabled, so identity does too; pickup and
        # interaction above stay enabled-only. A None tag is no tech.
        tag = next(
            (
                scalar(text, "type")
                for name, text, path in components or []
                if name == "TechTag" and goid(text) in roots
            ),
            None,
        )
        if tag:
            tech = enum.get(tag, "")
    if not tech:
        tech = ent_tech
    if tech:
        props["Scannable"] = tech in scanner
    p = entity["prefab"].lower()
    kind = category(entity)
    props.update(
        PDA=(kind == "PDA" or "/pdas/" in p or "/abandonedbase pda/" in p),
        DataBox=(kind == "DataBox" or "/databoxes/" in p),
        Fragment=(kind == "Fragment"),
        Fauna=(kind == "Fauna"),
        Flora=(kind == "Flora"),
    )
    # These are browsing labels, not assertions about runtime behavior.
    # Technical prefabs live under a technical folder segment wherever
    # that segment sits in the path (WorldEntities/VFX/..., not only a
    # leading vfx/), including atmosphere volumes and placed lights.
    segments = set(p.split("/"))
    technical = (
        bool(
            segments
            & {"misc", "vfx", "slots", "spawns", "atmosphere", "triggers", "audio", "lights"}
        )
        or (
            kind == "Other"
            and any(
                s in p
                for s in [
                    "spawner",
                    "trigger",
                    "volume",
                    "collision",
                    "particle",
                    "effect",
                    "sound",
                    "light",
                ]
            )
        )
    )
    props["Technical"] = technical
    props["Scenery"] = (
        not technical
        and kind
        in ["Terrain", "Wreck", "Base", "Landmark", "Other", "Flora", "Precursor"]
        and not any(props.get(k) is True for k in ["Interactive", "Scannable", "Item"])
    )
    return props, known, sorted({name for name, text, path in root_components})


def run():
    meta = json.loads((BASE / "data/metadata.json").read_text(encoding="utf-8-sig"))
    info = json.loads((BASE / "data/tech-info.json").read_text(encoding="utf-8-sig"))
    hierarchy = json.loads(
        (BASE / "evidence/object-component-hierarchy.json").read_text(
            encoding="utf-8-sig"
        )
    )
    scanner = {
        key for key, value in info["by_tech"].items() if "Scan time (s)" in value
    }
    enum = {
        int(value): name
        for name, value in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)",
            (BASE / "evidence/TechType.cs").read_text(encoding="utf-8-sig"),
            re.M,
        )
    }
    ent_path = BASE / "evidence/EntTechData.txt"
    ent_tech = (
        ent_tech_map(ent_path.read_text(encoding="utf-8-sig"), enum)
        if ent_path.exists()
        else {}
    )
    result = {}
    evidence = {}
    sources = {}
    cache = {}
    known_count = 0
    for entity in meta["types"]:
        stem = Path(entity["prefab"]).stem.lower()
        if stem not in cache:
            components = None
            folder = None
            for name in [
                # --load-all poi dumps win over monoBehaviour capability
                # dumps (serially a stem had only one; concurrent
                # preparation can produce both), then ion, then the
                # legacy tech-prefabs root.
                "poi-prefabs",
                "poi-targets",
                "capability-prefabs",
                "ion-prefabs",
                "tech-prefabs",
            ]:
                candidate = ROOT / "work" / name / stem
                if (candidate / "assets.xml").exists():
                    folder = candidate
                    components = dump(folder)
                    break
            cache[stem] = (components, folder)
        components, folder = cache[stem]
        props, known, root_components = classify(
            entity,
            components,
            hierarchy,
            scanner,
            enum,
            ent_tech.get(Path(entity["prefab"]).stem, ""),
        )
        if known:
            known_count += 1
        result[entity["id"]] = props
        evidence[entity["id"]] = {
            "root_identified": known,
            "root_components": root_components,
            "prefab": entity["prefab"],
            "dump": str(folder.relative_to(ROOT)) if folder else None,
        }
        if folder:
            p = folder / "assets.xml"
            sources[str(p.relative_to(ROOT))] = hashlib.sha256(
                p.read_bytes()
            ).hexdigest()
            for name, text, p in components:
                if name in hierarchy["IHandTarget"] or name in [
                    "PrefabIdentifier",
                    "TechTag",
                ]:
                    sources[str(p.relative_to(ROOT))] = hashlib.sha256(
                        p.read_bytes()
                    ).hexdigest()
    counts = {
        k: dict(
            collections.Counter(
                "unknown" if v[k] is None else str(v[k]).lower()
                for v in result.values()
            )
        )
        for k in next(iter(result.values()))
    }
    (BASE / "data/object-capabilities.json").write_text(
        json.dumps(result, indent=2) + "\n", encoding="utf-8"
    )
    report = {
        "method": "Local AssetStudio MonoBehaviour exports; exact root PrefabIdentifier; serialized Pickupable and m_Enabled; IHandTarget/Pickupable inheritance from Assembly-CSharp; game PDA scanner table. Category and scenery/technical tags are browsing classifications. No web data.",
        "entities": len(result),
        "identified_prefab_roots": known_count,
        "counts": counts,
        "limits": [
            "Pickupable is the enabled root component serialized isPickupable default. Runtime scripts, containment, inventory room and other conditions can alter pickup. Item means an enabled root Pickupable-derived component exists, including currently disabled pickup behavior.",
            "Interactive means an enabled component implements IHandTarget; it does not guarantee every scripted interaction currently succeeds.",
            "Scannable means the world metadata, root TechTag (enabled or not, as CraftData.GetTechType reads it) or EntTechData prefab-stem TechType has an extracted scanner entry. A missing TechType in every source remains unknown.",
            "A null value means corresponding component or TechType coverage is missing. Fauna, flora, fragment, scenery and technical tags are browsing classifications, not simulated behavior.",
        ],
        "source_dumps_sha256": sources,
        "entity_evidence": evidence,
    }
    report["classification_evidence_sha256"] = {
        str(p): hashlib.sha256(p.read_bytes()).hexdigest()
        for p in [
            BASE / "evidence/object-component-hierarchy.json",
            BASE / "evidence/TechType.cs",
            BASE / "data/tech-info.json",
            game_root() / "Managed/Assembly-CSharp.dll",
        ]
    }
    (BASE / "evidence/object-capabilities-extraction.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )
    print(
        json.dumps(
            {
                k: v
                for k, v in report.items()
                if k in ["entities", "identified_prefab_roots", "counts"]
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    run()
