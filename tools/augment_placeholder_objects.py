"""Recover fixed objects nested via PrefabPlaceholder in placed prefabs.

Generalises the ion-pedestal / PDA / databox / tablet recoveries: the
placeholder census (placeholder_census.py) finds every deterministic
PrefabPlaceholder child of a placed root that no existing consumer
expands. A candidate is recovered only when its child prefab root
carries a TechTag -- proven fixed pickupable/interactable object --
so nested props, flora, fauna and structure geometry are reported in
the census evidence instead of flooding the catalog. Placements are
composed through the authored prefab transform chain and the
serialized placed-root transform, deduplicated against existing
records, and original type/placement indices are retained.
"""

from pathlib import Path
import hashlib
import json
import struct

import extract_world as w
from augment_object_catalog import database, require_prefabs, root_tech
from extract_overlay_sites import load_dump, local_point, goid
from placeholder_census import write_census
from prefab_dump import prefab_stem

BASE = Path(__file__).resolve().parents[1]
ROOT = BASE


def _templates(meta, prefabs, report):
    """Candidate root classId -> [(child classId, local position, tech)]."""
    by_id = {entity["id"]: entity for entity in meta["types"]}
    templates = {}
    dropped = []
    seen_roots = {}
    for candidate in report["candidates"]:
        root_id = candidate["root_id"]
        if root_id not in seen_roots:
            entity = by_id[root_id]
            stem = prefab_stem(entity["prefab"])
            folder = ROOT / "work/placeholder-prefabs" / stem
            data = load_dump(folder)
            seen_roots[root_id] = (entity, folder, data)
        entity, folder, data = seen_roots[root_id]
        if not data:
            dropped.append({**candidate, "reason": "root dump missing"})
            continue
        transforms, monos = data
        go_to_t = {
            t["m_GameObject"]["m_PathID"]: tid for tid, t in transforms.items()
        }
        root_go = None
        for name, text, _path in monos:
            if name == "PrefabIdentifier" and f'string classId = "{root_id}"' in text:
                root_go = goid(text)
        if root_go is None or root_go not in go_to_t:
            dropped.append({**candidate, "reason": "root transform missing"})
            continue
        root_t = go_to_t[root_go]
        child = candidate["target"]
        child_stem = prefab_stem(candidate["target_prefab"])
        tech = ""
        for root_name in ("placeholder-prefabs", "capability-prefabs", "poi-targets"):
            child_folder = ROOT / "work" / root_name / child_stem
            if (child_folder / "assets.xml").is_file():
                tech = root_tech(child_folder, child)
                if tech:
                    break
        if not tech:
            dropped.append(
                {**candidate, "reason": "child root has no TechTag"}
            )
            continue
        matched = False
        for name, text, _path in monos:
            if name != "PrefabPlaceholder":
                continue
            if f'string prefabClassId = "{child}"' not in text:
                continue
            placeholder_go = goid(text)
            if placeholder_go not in go_to_t:
                continue
            local = local_point(transforms, go_to_t[placeholder_go], root_t)
            templates.setdefault(root_id, []).append((child, local, tech))
            matched = True
        if not matched:
            dropped.append(
                {**candidate, "reason": "placeholder transform missing"}
            )
    return templates, dropped


def run():
    meta = json.loads((BASE / "data/metadata.json").read_text(encoding="utf-8-sig"))
    prefabs = database()
    report = write_census(meta, prefabs)
    templates, dropped = _templates(meta, prefabs, report)
    records = list(
        struct.iter_unpack("<fffII", (BASE / "data/objects.bin").read_bytes())
    )
    ids = {entity["id"]: i for i, entity in enumerate(meta["types"])}
    seen = {(r[3], *[round(v, 1) for v in r[:3]]) for r in records}
    lang = w.jsonc(
        w.GAME / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json"
    )
    additions = []

    def add(child, pos, source, tech):
        if child not in ids:
            require_prefabs(prefabs, {child: "placeholder candidate"})
            ids[child] = len(meta["types"])
            meta["types"].append(
                {
                    "id": child,
                    "name": lang.get(
                        tech, Path(prefabs[child]).stem.replace("_", " ")
                    ),
                    "prefab": prefabs[child],
                    "tech": tech,
                }
            )
        entity = ids[child]
        key = (entity, *[round(v, 1) for v in pos])
        if key in seen:
            return
        if source not in meta["sources"]:
            meta["sources"].append(source)
        records.append((*pos, entity, meta["sources"].index(source)))
        seen.add(key)
        additions.append(
            {
                "entity_id": child,
                "name": meta["types"][entity]["name"],
                "prefab": prefabs[child],
                "position_xyz": pos,
                "source": source,
            }
        )

    if templates:
        sources = {
            meta["sources"][r[4]]
            for r in records
            if meta["types"][r[3]]["id"] in templates
        }
        done = set()

        def ingest(data, source):
            objects = w.decode_tree(data, source)
            transforms = w.TransformCache(objects)
            if source.startswith("BatchObjectsCache/"):
                batch = [int(v) for v in Path(source).stem.split("-")[-3:]]
                for obj in objects.values():
                    if not obj["parent"] and obj["trs"]:
                        p, q, scale = obj["trs"]
                        obj["trs"] = (
                            [v * 160 + off for v, off in zip(batch, w.ORIGIN)],
                            q,
                            scale,
                        )
            for obj in objects.values():
                if obj["cid"] not in templates or obj["id"] in done:
                    continue
                done.add(obj["id"])
                for child, local, tech in templates[obj["cid"]]:
                    pos = w.point(obj, local, objects, cache=transforms)
                    add(
                        child,
                        [round(v, 5) for v in pos],
                        source,
                        tech,
                    )

        for source in sorted(sources):
            blob = (w.BUILD / source).read_bytes()
            if source.startswith("BatchObjectsCache/"):
                ingest(blob, source)
            else:
                message, offset = w.msg(blob, 0)
                header = w.fields(message)
                for _ in range(w.one(header, 2)):
                    message, offset = w.msg(blob, offset)
                    fields = w.fields(message)
                    for key in (3, 4, 5):
                        size = w.one(fields, key)
                        if size:
                            ingest(blob[offset : offset + size], source)
                        offset += size
                if offset != len(blob):
                    raise ValueError("Unexpected game data: trailing bytes")

    (BASE / "data/metadata.json").write_text(
        json.dumps(meta, indent=2) + "\n", encoding="utf-8"
    )
    (BASE / "data/objects.bin").write_bytes(
        b"".join(struct.pack("<fffII", *record) for record in records)
    )
    evidence = {
        "method": (
            "Expand deterministic PrefabPlaceholder children with a "
            "root TechTag through authored and serialized transform "
            "chains; census evidence in placeholder-census.json."
        ),
        "census_counts": report["counts"],
        "by_component": report["by_component"],
        "candidates": len(report["candidates"]),
        "dropped": dropped,
        "placements": additions,
        "game_sources_sha256": {
            str(w.GAME / "StreamingAssets/SNUnmanagedData/prefabs.db"): hashlib.sha256(
                (w.GAME / "StreamingAssets/SNUnmanagedData/prefabs.db").read_bytes()
            ).hexdigest()
        },
    }
    (BASE / "evidence/placeholder-objects.json").write_text(
        json.dumps(evidence, indent=2) + "\n", encoding="utf-8"
    )
    print(
        "Placeholder census:",
        report["counts"],
        "added",
        len(additions),
        "placements; dropped",
        len(dropped),
        "candidates",
    )


if __name__ == "__main__":
    run()
