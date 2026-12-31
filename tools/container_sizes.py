#!/usr/bin/env python3
"""Merge serialized container sizes into the item-data tech-info.

Item Properties and Filters owns tech-info.json. The world-metadata
prefab dumps extract_tech_info.py scans do not include buildable
lockers, planters, aquariums or trash cans, so it found no
StorageContainer at all and every Inspect grid fell back to a list.
The encyclopedia prefab data is the working source: it dumps every
EntTech prefab, including those buildables, with their serialized
StorageContainer/SeamothStorageContainer width/height. This stage
joins those sizes into the staged tech-info, adds the prefab
classId -> TechType identities to the staged entity identifiers
(seed and other inventory-only prefabs resolve through them), and
fails the section loudly when the join proves nothing: zero
container sizes, or a tech whose prefab carries a storage
component without a usable size, is a broken import, not a list
fallback. Code-built containers (player, bioreactor, filtration,
escape pod, time capsule, Prawn) have no serialized size and stay
absent here; Inspect sizes those from game rules.
"""

import argparse
import json
import re
from pathlib import Path

from tech_sizes import container_size, merge_container_sizes

STORAGE_COMPONENTS = ("StorageContainer", "SeamothStorageContainer")


def _document_size(text):
    width = re.search(r"^[ \t]*SInt32 width = (-?\d+)", text, re.M)
    height = re.search(r"^[ \t]*SInt32 height = (-?\d+)", text, re.M)
    if not width or not height:
        return None
    return container_size(int(width[1]), int(height[1]))


def prefab_container_sizes(prefabs):
    """TechType -> ([sizes], storage_component_seen) from prefab data.

    Documents retain every prefab variant, so distinct sizes for one
    tech survive; scalars are the flattened fallback for a record
    whose documents were not retained.
    """
    result = {}
    for tech, record in (prefabs.get("by_tech") or {}).items():
        if not isinstance(record, dict):
            continue
        sizes = []
        seen = False
        documents = record.get("documents") or {}
        for component in STORAGE_COMPONENTS:
            for text in documents.get(component) or []:
                seen = True
                size = _document_size(text) if isinstance(text, str) else None
                if size:
                    sizes.append(size)
        if not sizes:
            scalars = record.get("scalars") or {}
            for component in STORAGE_COMPONENTS:
                values = scalars.get(component)
                if isinstance(values, dict):
                    seen = True
                    size = container_size(values.get("width"), values.get("height"))
                    if size:
                        sizes.append(size)
        if seen:
            result[tech] = (sizes, seen)
    return result


def merge_container_sizes_into(info, prefabs):
    """Join prefab container sizes into tech-info; fail loudly.

    Returns (techs_with_sizes, seed_techs_checked). A tech whose
    prefab carries a storage component but no usable width/height,
    and a result with no container sizes at all, both raise: the
    section must not publish a tech-info Inspect cannot grid.
    Plantable (seed/cutting) techs must carry an item_size; a
    missing one takes TechData's documented 1x1 default, the same
    normalisation extract_tech_info applies to TechData entries.
    """
    by_tech = info.setdefault("by_tech", {})
    found = prefab_container_sizes(prefabs)
    missing = sorted(tech for tech, (sizes, _seen) in found.items() if not sizes)
    if missing:
        raise ValueError(
            "Storage component without a usable container size for: "
            + ", ".join(missing)
        )
    merged_count = 0
    for tech, (sizes, _seen) in sorted(found.items()):
        merged = merge_container_sizes(sizes)
        if merged:
            by_tech.setdefault(tech, {})[merged[0]] = merged[1]
            merged_count += 1
    if not merged_count:
        raise ValueError(
            "No container sizes in prefab data; refusing to publish "
            "tech-info without Inspect container grids"
        )
    seeds = 0
    for tech, record in (prefabs.get("by_tech") or {}).items():
        if not isinstance(record, dict):
            continue
        if "Plantable" not in (record.get("scalars") or {}):
            continue
        seeds += 1
        entry = by_tech.setdefault(tech, {})
        if "item_size" not in entry:
            entry["item_size"] = [1, 1]
    return merged_count, seeds


def merge_identifiers(identifiers, prefabs):
    """Add prefab classId -> TechType identities; returns added count.

    Existing entries win: metadata identity is authoritative, and a
    prefab record only fills classIds nothing else resolved.
    """
    added = 0
    for tech, record in (prefabs.get("by_tech") or {}).items():
        if not isinstance(record, dict):
            continue
        class_ids = set()
        scalars = (record.get("scalars") or {}).get("PrefabIdentifier") or {}
        if isinstance(scalars, dict) and scalars.get("classId"):
            class_ids.add(str(scalars["classId"]))
        for text in (record.get("documents") or {}).get("PrefabIdentifier") or []:
            if isinstance(text, str):
                match = re.search(r'classId = "([^"]+)"', text)
                if match:
                    class_ids.add(match[1])
        for class_id in sorted(class_ids):
            if class_id not in identifiers:
                identifiers[class_id] = {
                    "tech_name": tech,
                    "tech_id": None,
                    "prefab_id": class_id,
                    "source": "prefab_data",
                }
                added += 1
    return added


def read(path):
    return json.loads(Path(path).read_text(encoding="utf-8-sig"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tech-info", type=Path, required=True)
    parser.add_argument("--prefab-data", type=Path, required=True)
    parser.add_argument("--identifiers", type=Path, required=True)
    args = parser.parse_args()
    info = read(args.tech_info)
    prefabs = read(args.prefab_data)
    identifiers = read(args.identifiers)
    containers, seeds = merge_container_sizes_into(info, prefabs)
    added = merge_identifiers(identifiers, prefabs)
    args.tech_info.write_text(
        json.dumps(info, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    args.identifiers.write_text(
        json.dumps(identifiers, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )
    print(
        f"Container sizes for {containers} techs, "
        f"{seeds} plantable techs checked, {added} prefab identities added"
    )


if __name__ == "__main__":
    main()
