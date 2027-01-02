"""Expand actual ion pedestal placeholders; preserve all original object indices.

Uses local game source and AssetStudio --load-all dumps in work/ion-prefabs.
No live save, procedural loot or external coordinates are inferred.
"""

from pathlib import Path
from game_layout import bundle_dir
import argparse, json, re, struct, hashlib
import extract_world as w
from augment_object_catalog import database, require_prefabs
from extract_overlay_sites import load_dump, local_point, goid

BASE = Path(__file__).resolve().parents[1]
ROOT = BASE
CUBE = "38ebd2e5-9dcc-4d7a-ada4-86a22e01191a"
DEPOSIT = "41406e76-4b4c-4072-86f8-f5b8e6523b73"
ROOTS = {
    "7e1e5d12-7169-4ff9-abcd-520f11196764": "ioncrystalpedestal",
    "2ef1bd46-ebf0-459e-a0bf-f941fa94e5d7": "ioncrystalpedestal_small",
    "2213b907-3231-4c7a-aeaf-03e7c7d349d8": "ioncrystalpedestal_cache1",
    "ea65ef91-e875-4157-99f9-a8f4f6dc92f8": "precursor_lavacastlebase_ioncrystalpedestal",
    "2db600ca-25f7-4000-93a5-f8c2a4ec0387": "precursor_lavacastlebase_drillable_ioncrystalpedestal",
}


DEPOSIT_INFO = {
    "Deposit resources": "Ion cube",
    "Yield per broken piece": "1–2",
    "Deposit mesh pieces": "6",
    "Whole deposit yield": "6–12",
    "Health per drillable piece": "200",
    "Drop rule": "Ordered PlayerEntropy chance tests (0.7, then guaranteed fallback); both entries produce Ion cube",
    "Pickup behavior": "Drillable deposit; not directly pickupable",
}


def patch_tech_info():
    """Add the deposit entry to tech-info without touching metadata.

    Split from the placement pass so the catalog chain can make
    metadata final (deposit type included) before extract_tech_info
    counts fragment hosts, then patch its output afterwards.  No
    stage after extract_tech_info may add metadata types, or the
    fragment coverage denominator can never match the final type
    count and coverage can never complete.
    """
    info_path = BASE / "data/tech-info.json"
    info = json.loads(info_path.read_text(encoding="utf-8-sig"))
    info["by_entity"][DEPOSIT] = dict(DEPOSIT_INFO)
    info_path.write_text(json.dumps(info, indent=2) + "\n", encoding="utf-8")


# Recover pedestal contents from actual exported prefab templates before instantiating placements.
def templates():
    out = {}
    used = set()
    for cid, stem in ROOTS.items():
        folder = ROOT / "work/ion-prefabs" / stem
        transforms, monos = load_dump(folder)
        gt = {t["m_GameObject"]["m_PathID"]: id for id, t in transforms.items()}
        root = next(
            goid(s)
            for name, s, p in monos
            if name == "PrefabIdentifier" and f'string classId = "{cid}"' in s
        )
        used.add(folder / "assets.xml")
        targets = []
        for name, s, p in monos:
            if name != "PrefabPlaceholder":
                continue
            match = re.search(r'string prefabClassId = "([^"]+)"', s)
            if match and match[1] in [CUBE, DEPOSIT]:
                point = local_point(transforms, gt[goid(s)], gt[root])
                targets.append((match[1], point, p.name))
                used.add(p)
        if not (len(targets) == 1):
            raise ValueError((stem, len(targets)))
        # Keep each transform contributing to the authored local coordinate as evidence.
        used.update(folder / (str(t) + ".txt") for t in transforms)
        out[cid] = targets
    return out, used


def run(placements=True, tech_info=True):
    if not placements:
        if tech_info:
            patch_tech_info()
        return None
    meta = json.loads((BASE / "data/metadata.json").read_text(encoding="utf-8-sig"))
    prefabs = database()
    require_prefabs(
        prefabs,
        {CUBE: "ion cube", DEPOSIT: "ion cube deposit", **ROOTS},
    )
    ids = {e["id"]: i for i, e in enumerate(meta["types"])}
    if CUBE not in ids:
        raise ValueError(
            f"metadata.json has no type for the ion cube classId ({CUBE}); "
            "run the world extraction before augmenting ion cubes"
        )
    records = list(
        struct.iter_unpack("<fffII", (BASE / "data/objects.bin").read_bytes())
    )
    before = len(records)
    before_cube = sum(r[3] == ids[CUBE] for r in records)
    roots, used = templates()
    sources = {
        meta["sources"][r[4]] for r in records if meta["types"][r[3]]["id"] in roots
    }
    seen = {(r[3], *[round(v, 1) for v in r[:3]]) for r in records}
    root_seen = set()
    additions = []
    if DEPOSIT not in ids:
        ids[DEPOSIT] = len(meta["types"])
        meta["types"].append(
            dict(id=DEPOSIT, name="Ion cube deposit", prefab=prefabs[DEPOSIT], tech="")
        )

    def ingest(data, source):
        objects = w.decode_tree(data, source)
        transforms = w.TransformCache(objects)
        if source.startswith("BatchObjectsCache/"):
            batch = [int(v) for v in Path(source).stem.split("-")[-3:]]
            for o in objects.values():
                if not o["parent"] and o["trs"]:
                    p, q, s = o["trs"]
                    o["trs"] = (
                        [v * 160 + off for v, off in zip(batch, w.ORIGIN)],
                        q,
                        s,
                    )
        for obj in objects.values():
            if obj["cid"] not in roots or obj["id"] in root_seen:
                continue
            root_seen.add(obj["id"])
            for cid, local, dump in roots[obj["cid"]]:
                position = [round(v, 5) for v in w.point(obj, local, objects, cache=transforms)]
                entity = ids[cid]
                key = (entity, *[round(v, 1) for v in position])
                if key in seen:
                    continue
                seen.add(key)
                records.append((*position, entity, meta["sources"].index(source)))
                additions.append(
                    dict(
                        entity_id=cid,
                        position_xyz=position,
                        source=source,
                        root_id=obj["id"],
                        root_class_id=obj["cid"],
                        root_prefab=prefabs[obj["cid"]],
                        placeholder_dump=str(
                            Path("work/ion-prefabs") / ROOTS[obj["cid"]] / dump
                        ),
                        local_position=local,
                    )
                )

    for source in sorted(sources):
        path = w.BUILD / source
        used.add(path)
        b = path.read_bytes()
        if source.startswith("BatchObjectsCache/"):
            ingest(b, source)
        else:
            m, p = w.msg(b, 0)
            header = w.fields(m)
            for _ in range(w.one(header, 2)):
                m, p = w.msg(b, p)
                fields = w.fields(m)
                for k in [3, 4, 5]:
                    size = w.one(fields, k)
                    if size:
                        ingest(b[p : p + size], source)
                    p += size
            if not (p == len(b)):
                raise ValueError('Unexpected game data: p == len(b)')
    for stem in ROOTS.values():
        used.update((bundle_dir(w.GAME)).glob(stem + ".prefab_*.bundle"))
    for path in [
        w.GAME / "Managed/Assembly-CSharp.dll",
        w.GAME / "StreamingAssets/SNUnmanagedData/prefabs.db",
    ]:
        used.add(path)
    if tech_info:
        patch_tech_info()
    (BASE / "data/metadata.json").write_text(
        json.dumps(meta, indent=2) + "\n", encoding="utf-8"
    )
    (BASE / "data/objects.bin").write_bytes(
        b"".join(struct.pack("<fffII", *r) for r in records)
    )
    report_path = BASE / "evidence/ion-cubes-extraction.json"
    previous = (
        json.loads(report_path.read_text(encoding="utf-8-sig"))["placements"]
        if report_path.exists()
        else []
    )
    placements = previous + additions
    report = dict(
        method="One authored PrefabPlaceholder per actual ion pedestal; complete prefab-local and serialized placed-root transformation chains. Original type and placement indices retained.",
        loose_cube_count=sum(r[3] == ids[CUBE] for r in records),
        drillable_deposit_count=sum(r[3] == ids[DEPOSIT] for r in records),
        root_families={
            stem: sum(a["root_class_id"] == cid for a in placements)
            for cid, stem in ROOTS.items()
        },
        placements=placements,
        limits=[
            "Authored initial anchors, not live-save availability, collection or spawn-restriction simulation. Pillars animate vertically when approached.",
            "The drillable deposit is separate and is not counted as a loose pickupable ion cube. Random drilled loot positions/amounts and runtime generators are not expanded into invented fixed cube markers.",
            "Searched available prefab component exports for direct cube/pedestal placeholders and expanded five actual pedestal families. Arbitrary nested/runtime scripted cube production is not guaranteed.",
        ],
        sources_sha256={
            str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(used)
        },
    )
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(
        "Added",
        len(records) - before,
        "placements; loose ion cubes",
        report["loose_cube_count"],
        "(previous",
        before_cube,
        "); drillable ion deposits",
        report["drillable_deposit_count"],
    )
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("game", nargs="?", help="game root (unused; paths are build-relative)")
    parser.add_argument(
        "--placements-only",
        action="store_true",
        help="expand placements and finalise metadata; do not patch tech-info",
    )
    parser.add_argument(
        "--tech-info-only",
        action="store_true",
        help="patch the deposit entry into tech-info; do not touch metadata",
    )
    args = parser.parse_args()
    run(
        placements=not args.tech_info_only,
        tech_info=not args.placements_only,
    )
