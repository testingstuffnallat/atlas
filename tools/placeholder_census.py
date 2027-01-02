"""Prefab-wide placeholder census over every placed type's prefab dump.

The capability stage already dumps every placed metadata type's prefab
(monoBehaviour, with GameObjects named in the asset list). This module scans those dumps -- plus the
overlay/tech dump roots -- for every MonoBehaviour whose name ends in
"Placeholder" (PrefabPlaceholder, EntitySlotsPlaceholder,
PlantPlaceholder, PiecePlaceholder, CoralOldPlaceholder,
EnvironmentPlaceholder, and any sibling a game update adds), records
each authored placeholder's target classId, and classifies it:

- ``handled``: an existing consumer already expands it (overlay
  PDA/databox, orange tablet, ion pedestals, entity slots, structure
  geometry).
- ``candidate``: a deterministic PrefabPlaceholder child that no
  consumer expands; augment_placeholder_objects.py recovers those
  whose child prefab root carries a TechTag (a fixed pickupable /
  interactable object), and reports the rest with a drop reason.
- ``reported``: placeholder types with no proven fixed-object
  semantics; counted and listed, never expanded by guessing.

No game data is written; the census is evidence only.
"""

from pathlib import Path
import collections
import json
import re
import xml.etree.ElementTree as ET

from prefab_dump import dump_scanned, prefab_stem

BASE = Path(__file__).resolve().parents[1]
ROOT = BASE

DUMP_ROOTS = (
    "capability-prefabs",
    "poi-prefabs",
    "poi-targets",
    "tech-prefabs",
    "placeholder-prefabs",
)

# Child prefab paths already expanded by extract_overlay_sites /
# augment_object_catalog. Mirrors extract_overlay_sites.kind().
_HANDLED_CHILD_MARKERS = ("/databoxes/", "/pdas/", "/abandonedbase pda/")

# Ion pedestal children expanded by augment_ion_cubes (Subnautica).
ION_CHILDREN = {
    "38ebd2e5-9dcc-4d7a-ada4-86a22e01191a",  # ion cube
    "41406e76-4b4c-4072-86f8-f5b8e6523b73",  # ion cube deposit
}
# Dedicated placed orange tablet expanded by augment_object_catalog.
TABLET_CHILD = "58247109-68b9-411f-b90f-63461df9753a"


def _asset_file(folder, name, path_id):
    """Exported dump file for one asset, across flat/nested layouts."""
    folder = Path(folder)
    stems = [str(path_id)]
    if name:
        stems += [
            f"{name} @{path_id}",
            f"{name}_#{path_id}",
            f"{name}_{path_id}",
            f"{name}-{path_id}",
            f"{path_id}_{name}",
            f"{path_id}-{name}",
        ]
    for stem in stems:
        for suffix in (".txt", ".json"):
            candidate = folder / (stem + suffix)
            if candidate.is_file():
                return candidate
    wanted = {stem for stem in stems}
    for path in folder.rglob("*"):
        if path.is_file() and path.suffix in (".txt", ".json") and path.stem in wanted:
            return path
    return None


def scan_dump(folder):
    """Placeholder components in one prefab dump.

    Returns a list of dicts: component name, target classId (or None),
    GameObject PathID, and the dump file the evidence came from.
    """
    folder = Path(folder)
    assets = folder / "assets.xml"
    if not assets.is_file():
        return []
    try:
        entries = list(ET.parse(assets).getroot())
    except (OSError, ET.ParseError):
        return []
    found = []
    for entry in entries:
        name = entry.findtext("Name") or ""
        if entry.findtext("Type") != "MonoBehaviour":
            continue
        if not name.endswith("Placeholder"):
            continue
        path = _asset_file(folder, name, entry.findtext("PathID"))
        text = ""
        if path is not None:
            try:
                text = path.read_text(encoding="utf-8-sig", errors="replace")
            except OSError:
                text = ""
        target = re.search(r'string prefabClassId = "([^"]+)"', text)
        game_object = re.search(
            r"PPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n"
            r"\t\tSInt64 m_PathID = (-?\d+)",
            text,
        )
        found.append(
            {
                "component": name,
                "target": target[1] if target else None,
                "game_object": int(game_object[1]) if game_object else None,
                "dump_file": path.name if path else None,
            }
        )
    return found


def classify(component, target, target_prefab):
    """handled / candidate / reported for one authored placeholder."""
    if component == "EntitySlotsPlaceholder":
        # Probabilistic spawn slots, decoded by extract_world.
        return "handled"
    if component != "PrefabPlaceholder":
        # Plant/Piece/CoralOld/Environment and any sibling: no proven
        # fixed-object semantics in the assembly evidence, so they are
        # counted and reported, never expanded by guessing.
        return "reported"
    if not target or not target_prefab:
        return "reported"
    if target in ION_CHILDREN or target == TABLET_CHILD:
        return "handled"
    lower = target_prefab.lower()
    if any(marker in lower for marker in _HANDLED_CHILD_MARKERS):
        return "handled"
    if "_pda" in Path(lower).stem:
        return "handled"
    return "candidate"


def census(meta, prefabs, work_root=None):
    """Scan every placed type's dump; return the census report dict.

    ``meta`` is decoded metadata.json, ``prefabs`` maps classId to
    prefab path (prefabs.db). Types whose dump is missing are counted
    as unscanned rather than silently treated as placeholder-free.
    """
    work = Path(work_root) if work_root else ROOT / "work"
    roots = []
    unscanned = []
    counts = collections.Counter()
    by_component = collections.Counter()
    candidates = []
    for entity in meta["types"]:
        stem = prefab_stem(entity["prefab"])
        folder = None
        for root_name in DUMP_ROOTS:
            candidate = work / root_name / stem
            if dump_scanned(candidate):
                folder = candidate
                break
        if folder is None:
            unscanned.append(entity["prefab"])
            continue
        placeholders = scan_dump(folder)
        if not placeholders:
            continue
        entries = []
        for item in placeholders:
            target_prefab = prefabs.get(item["target"]) if item["target"] else None
            status = classify(item["component"], item["target"], target_prefab)
            counts[status] += 1
            by_component[item["component"]] += 1
            entry = {
                **item,
                "target_prefab": target_prefab,
                "status": status,
            }
            entries.append(entry)
            if status == "candidate":
                candidates.append(
                    {
                        "root_id": entity["id"],
                        "root_prefab": entity["prefab"],
                        "target": item["target"],
                        "target_prefab": target_prefab,
                    }
                )
        roots.append(
            {
                "root_id": entity["id"],
                "root_prefab": entity["prefab"],
                "dump": str(folder.relative_to(work)) if folder.is_relative_to(work) else str(folder),
                "placeholders": entries,
            }
        )
    return {
        "method": (
            "Scan every placed metadata type's prefab dump for "
            "MonoBehaviours named *Placeholder; classify each authored "
            "placeholder handled/candidate/reported. Candidates are "
            "deterministic PrefabPlaceholder children no existing "
            "consumer expands."
        ),
        "placed_types": len(meta["types"]),
        "scanned_types": len(meta["types"]) - len(unscanned),
        "unscanned_types": sorted(unscanned),
        "roots_with_placeholders": len(roots),
        "counts": dict(counts),
        "by_component": dict(by_component),
        "candidates": candidates,
        "roots": roots,
        "limits": [
            "One level: placeholders inside a candidate child prefab are "
            "counted only when that child is itself a placed type.",
            "Spawn restrictions and active-state changes are not simulated.",
            "Non-PrefabPlaceholder types are reported, not expanded: no "
            "proven fixed-object semantics.",
        ],
    }


def write_census(meta, prefabs, work_root=None, evidence_dir=None):
    report = census(meta, prefabs, work_root=work_root)
    folder = Path(evidence_dir) if evidence_dir else BASE / "evidence"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "placeholder-census.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )
    return report
