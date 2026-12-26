"""Audit display categories and numbered variants from local extracted game data."""

from pathlib import Path
from game_layout import game_root, bundle_dir, find_bundle, dotnet
import json, re, collections

BASE = Path(__file__).resolve().parents[1]


def category(e):
    p = e["prefab"].lower()
    t = e["tech"].lower()
    n = e["name"].lower()
    stem = Path(p).stem
    if "rudimentary" in n and "tablet" in n:
        return "Precursor"
    if "tablet" in n or t.startswith("precursorkey"):
        return "Tablets"
    # Specific object kinds win over the precursor theme: an emperor
    # egg, a warper spawner and a precursor PDA are still an egg, a
    # creature and a PDA for browsing and capability filters.
    if t == "pda" or "/pda/" in p or "pda" in stem:
        return "PDA"
    if "databox" in p or "databox" in t:
        return "DataBox"
    if "/eggs/" in p or t.endswith(("egg", "eggundiscovered")):
        return "Eggs"
    if "/fragments/" in p or t.endswith("fragment"):
        return "Fragment"
    if "/creatures/" in p or t in ["floater", "largefloater"]:
        return "Fauna"
    if t == "timecapsule" or "timecapsule" in stem.replace(" ", "").replace("_", ""):
        return "TimeCapsule"
    # Actual vent prefabs only: atmosphere volumes and lights with
    # vent names are technical scenery, not vents.
    if "/environment/" in p and stem.startswith("thermalvent"):
        return "ThermalVent"
    if "/environment/" in p and stem.startswith("geyser"):
        return "Geyser"
    if "precursor" in p + " " + t + " " + n:
        return "Precursor"
    if "escapepod" in p or "lifepod" in p:
        return "Lifepod"
    if "/environment/wrecks/explorablewreck_" in p or (
        "/shipwreck/" in p
        and stem.startswith("shipwreck")
        and stem[9:].isdigit()
    ):
        return "LargeWreck"
    if stem.startswith("crashed_ship_chunk") or stem == "explodedwreckage":
        return "Wreck"
    if t in [
        "floatingstone",
        "membraintree",
        "purplebraincoral",
        "crashhome",
        "redtiprockthings",
    ]:
        return "Flora"
    if "skeleton" in t:
        return "Landmark"
    if "/tools/" in p:
        return "Equipment"
    if "/food/" in p:
        return "Food"
    if (
        t in ["limestonechunk", "sandstonechunk", "shalechunk", "basaltchunk"]
        or t.startswith("drillable")
        or any(
            s in stem for s in ["limestone", "sandstone", "shale", "basalt", "obsidian"]
        )
    ):
        return "Outcrop"
    if "/natural/" in p:
        return "Material"
    if "/debris/" in p or "/wrecks/" in p or "/environment/aurora/" in p:
        return "Wreck"
    # A plant's parent folder can contain a base: classify the actual object.
    if "/doodads/" in p:
        if any(
            s in stem
            for s in [
                "entrance",
                "lower_plate",
                "connector",
                "collision",
                "stalactite",
                "skeleton",
                "skeletal",
                "_bone",
                "_rib",
                "rock",
                "cliff",
                "lava_plate",
                "lava_leak",
            ]
        ):
            return (
                "Landmark"
                if any(s in stem for s in ["skeleton", "skeletal", "_bone", "_rib"])
                else "Terrain"
            )
        if any(s in p for s in ["/coral_reef/", "/coral_reef_light/", "/land/"]):
            return "Flora"
        if "/lost_river/" in p and any(
            s in stem for s in ["plant", "tree", "root", "coral", "lilly", "amoeboid"]
        ):
            return "Flora"
        if "/lava/" in p or "/geometry/" in p:
            return "Terrain"
    if (
        "/abandonedbases/" in p
        or "submarine/build" in p
        or ("/researchbase/" in p and stem.startswith("base_"))
        or stem.startswith("alterra_base_")
        or any(s in stem for s in ["lostriverbase", "lavacastlebase"])
    ):
        return "Base"
    if any(s in p for s in ["aurora", "abandoned", "degas", "alien"]):
        return "Landmark"
    return "Other"


def numberless(name):
    return " ".join(re.sub(r"\d+", " ", name.replace("_", " ")).split())


# Keep identity-sensitive objects such as wrecks and lifepods separate when merging numbered variants.
def protected(e):
    return any(
        s in e["prefab"].lower().split("/")[-1]
        for s in [
            "escapepod",
            "lifepod",
            "wreck",
            "pda",
            "console",
            "terminal",
            "teleporter",
            "entry_door",
            "entry door",
        ]
    )


def signature(e, info):
    # Cosmetic indices in component names are not gameplay differences.
    props = {numberless(k): v for k, v in info["by_entity"].get(e["id"], {}).items()}
    return json.dumps(
        [e["tech"], props, info.get("capabilities", {}).get(e["id"])], sort_keys=True
    )


def build(meta, info):
    entries = {
        e["id"]: {"name": e["name"], "kind": category(e), "original_name": e["name"]}
        for e in meta["types"]
    }
    candidates = collections.defaultdict(list)
    for e in meta["types"]:
        if not protected(e):
            candidates[(category(e), numberless(e["name"]).casefold())].append(e)
    merged = []
    retained = []
    for (_, base), es in candidates.items():
        names = {e["name"] for e in es}
        if len(names) < 2 or not any(re.search(r"\d", n) for n in names):
            continue
        sigs = {signature(e, info) for e in es}
        if len(sigs) > 1:
            retained.append(
                {
                    "names": sorted(names),
                    "reason": "Different TechTypes or extracted gameplay properties / coverage",
                }
            )
            continue
        label = min(
            (numberless(e["name"]) for e in es), key=lambda x: (x.casefold(), x)
        )
        for e in es:
            entries[e["id"]]["name"] = label
        merged.append(
            {
                "name": label,
                "original_names": sorted(names),
                "entities": [e["id"] for e in es],
            }
        )
    # Never hide distinct gameplay defaults behind the same displayed row.
    collisions = collections.defaultdict(list)
    for e in meta["types"]:
        collisions[(category(e), entries[e["id"]]["name"])].append(e)
    for (kind, name), es in collisions.items():
        signatures = sorted({signature(e, info) for e in es})
        if len(signatures) < 2:
            continue
        for e in es:
            index = signatures.index(signature(e, info)) + 1
            entries[e["id"]]["name"] = f"{name}, Variant {index}"
    report = {
        "types": len(entries),
        "categories": dict(collections.Counter(e["kind"] for e in entries.values())),
        "merged_numbered_groups": merged,
        "retained_numbered_groups": retained,
        "limits": [
            "Categories are browsing classifications from actual prefab paths, TechTypes and names. No web data.",
            "Numbered cosmetic variants merge only when TechType and available extracted gameplay properties agree. Unknown and known property sets stay distinct.",
            "Escapepod and wreck-named prefabs retain their numbered identities. Functional PDA, console, terminal, teleporter and entry-door variants are also kept separate where interaction-data equivalence has not been established. Original prefab IDs, positions and data are preserved.",
        ],
    }
    return entries, report


if __name__ == "__main__":
    meta = json.loads((BASE / "data/metadata.json").read_text(encoding="utf-8-sig"))
    info = json.loads((BASE / "data/tech-info.json").read_text(encoding="utf-8-sig"))
    info["capabilities"] = (
        json.loads(
            (BASE / "data/object-capabilities.json").read_text(encoding="utf-8-sig")
        )
        if (BASE / "data/object-capabilities.json").exists()
        else {}
    )
    entries, report = build(meta, info)
    (BASE / "data/catalog.json").write_text(
        json.dumps(entries, indent=2) + "\n", encoding="utf-8"
    )
    (BASE / "data/catalog-report.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )
    print(
        json.dumps(
            {
                "categories": report["categories"],
                "merged_groups": len(report["merged_numbered_groups"]),
                "retained_groups": len(report["retained_numbered_groups"]),
            },
            indent=2,
        )
    )
