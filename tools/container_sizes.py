#!/usr/bin/env python3
"""Merge serialized container sizes into the item-data tech-info.

Item Properties and Filters owns tech-info.json. The world-metadata
prefab dumps extract_tech_info.py scans do not include buildable
lockers, planters, aquariums or trash cans, so it found no
StorageContainer at all and every Inspect grid fell back to a list.
The encyclopedia prefab data is the working source for EntTech
prefabs: it dumps every EntTech prefab, including those buildables,
with their serialized StorageContainer/SeamothStorageContainer
width/height. Some container hosts are not EntTech prefabs at all
(the alien-containment planter, scanner-room functionality, the
filtration module, the Cyclops built-in lockers and the lifepod
locker live in their own prefab/scene bundles), so the stage also
dumps those bundles by stem and this tool joins their serialized
StorageContainer sizes under the host TechType the save reader
records. A missing stem dump, a dump with no usable storage size,
or disagreeing sizes for one host all fail the section loudly:
publishing a tech-info Inspect cannot grid is a broken import, not
a list fallback. The same applies to a tech whose EntTech prefab
carries a storage component without a usable size, and to a result
with no container sizes at all.

Code-built containers with no serialized size anywhere (player,
bioreactor, time capsule) stay absent here; Inspect sizes those
from game rules. The Prawn suit is the trap in the other
direction: its prefab serializes a 6x2 StorageContainer, but the
game resizes that container in code to 6 by 4 plus one row per
storage module, so the serialized size is never published and
Inspect keeps the code rule.
"""

import argparse
import json
import re
from pathlib import Path

from tech_sizes import container_size, merge_container_sizes

STORAGE_COMPONENTS = ("StorageContainer", "SeamothStorageContainer")

# Techs whose serialized container size is not the runtime size:
# Exosuit.UpdateStorageSize resizes its container in code, so the
# prefab's 6x2 must not reach tech-info.
CODE_RESIZED_TECHS = frozenset({"Exosuit"})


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
        if tech in CODE_RESIZED_TECHS or not isinstance(record, dict):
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


def stem_container_sizes(stem_dumps):
    """TechType -> [sizes] from non-EntTech bundle stem dumps.

    stem_dumps is [(stem, tech, dump_dir)]: the stage dumps each
    bundle's StorageContainer MonoBehaviours into dump_dir. Every
    storage document in the dump must carry a usable width/height
    and a dump with no storage document at all is a missing stem,
    not an empty result: both raise naming the stem.
    """
    result = {}
    for stem, tech, folder in stem_dumps:
        folder = Path(folder)
        if not folder.is_dir():
            raise ValueError(
                f"Container size dump for stem {stem} is missing: {folder}"
            )
        sizes = []
        documents = 0
        for path in sorted(folder.rglob("*.txt")):
            # Dump files are "<name> @<pathID>.txt" and separator
            # variants of it; the component name plus an optional
            # PathID token identifies a storage document.
            if not re.fullmatch(
                r"(?:-?\d+[ _-])?(?:StorageContainer|SeamothStorageContainer)"
                r"(?:[ _#@-].*)?",
                path.stem,
            ):
                continue
            documents += 1
            size = _document_size(path.read_text(encoding="utf-8-sig", errors="ignore"))
            if not size:
                raise ValueError(
                    f"Storage component without a usable container size "
                    f"in stem {stem}: {path.name}"
                )
            sizes.append(size)
        if not documents:
            raise ValueError(
                f"No StorageContainer dump for stem {stem} in {folder}; "
                "the bundle stem is missing or the dump filter matched nothing"
            )
        result.setdefault(tech, []).extend(sizes)
    return result


def merge_container_sizes_into(info, prefabs, stem_dumps=()):
    """Join prefab and stem-dump container sizes into tech-info.

    Returns (techs_with_sizes, seed_techs_checked). A tech whose
    prefab carries a storage component but no usable width/height,
    disagreeing stem sizes for one host tech, and a result with no
    container sizes at all, all raise: the section must not publish
    a tech-info Inspect cannot grid. Plantable (seed/cutting) techs
    must carry an item_size; a missing one takes TechData's
    documented 1x1 default, the same normalisation
    extract_tech_info applies to TechData entries.
    """
    by_tech = info.setdefault("by_tech", {})
    # A code-resized tech may already carry its serialized size
    # from extract_tech_info; it is not the runtime grid.
    for tech in CODE_RESIZED_TECHS:
        entry = by_tech.get(tech)
        if isinstance(entry, dict):
            entry.pop("container_size", None)
            entry.pop("container_sizes", None)
    found = prefab_container_sizes(prefabs)
    missing = sorted(tech for tech, (sizes, _seen) in found.items() if not sizes)
    if missing:
        raise ValueError(
            "Storage component without a usable container size for: "
            + ", ".join(missing)
        )
    merged_techs = set()
    for tech, (sizes, _seen) in sorted(found.items()):
        merged = merge_container_sizes(sizes)
        if merged:
            by_tech.setdefault(tech, {})[merged[0]] = merged[1]
            merged_techs.add(tech)
    for tech, sizes in sorted(stem_container_sizes(stem_dumps).items()):
        distinct = sorted({tuple(size) for size in sizes})
        if len(distinct) != 1:
            raise ValueError(
                f"Disagreeing container sizes for {tech} from stem dumps: "
                + ", ".join(f"{width}x{height}" for width, height in distinct)
            )
        entry = by_tech.setdefault(tech, {})
        entry.pop("container_sizes", None)
        entry["container_size"] = list(distinct[0])
        merged_techs.add(tech)
    if not merged_techs:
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
    return len(merged_techs), seeds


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


def parse_stem_dump(value):
    """STEM=TECH=DUMP_DIR for one non-EntTech host bundle dump."""
    stem, separator, rest = value.partition("=")
    tech, separator2, folder = rest.partition("=")
    if not separator or not separator2 or not stem or not tech or not folder:
        raise argparse.ArgumentTypeError(
            f"--stem-dump expects STEM=TECH=DUMP_DIR, got {value!r}"
        )
    return stem, tech, Path(folder)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tech-info", type=Path, required=True)
    parser.add_argument("--prefab-data", type=Path, required=True)
    parser.add_argument("--identifiers", type=Path, required=True)
    parser.add_argument(
        "--stem-dump",
        type=parse_stem_dump,
        action="append",
        default=[],
        metavar="STEM=TECH=DUMP_DIR",
        help="StorageContainer dump of a non-EntTech host bundle stem",
    )
    args = parser.parse_args()
    info = read(args.tech_info)
    prefabs = read(args.prefab_data)
    identifiers = read(args.identifiers)
    containers, seeds = merge_container_sizes_into(info, prefabs, args.stem_dump)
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
