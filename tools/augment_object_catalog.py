"""Promote authored prefab-contained PDA/databox/tablet placements into object catalog.

Run after prepare_overlay_sites.py / extract_overlay_sites.py and orange tablet
prefab dumps. Existing placement/type indices are retained, making augmentation
idempotent without changing existing visit keys. No game files are written.
"""

from pathlib import Path
from game_layout import game_root, bundle_dir, find_bundle, dotnet
import json, re, struct, hashlib
import extract_world as w
from extract_overlay_sites import load_dump, local_point, goid
from game_profile import profile_from_metadata

BASE = Path(__file__).resolve().parents[1]
ROOT = BASE


def database():
    b = (w.GAME / "StreamingAssets/SNUnmanagedData/prefabs.db").read_bytes()
    offset = 4
    result = {}
    for _ in range(int.from_bytes(b[:4], "little")):
        key, offset = w.msg(b, offset)
        value, offset = w.msg(b, offset)
        result[key.decode()] = value.decode()
    return result


def require_prefabs(prefabs, required):
    """Fail loudly when a hardcoded classId is absent from prefabs.db.

    ``required`` maps classId -> role (what the GUID is for). A game update
    that renames/removes a prefab otherwise surfaces as a bare KeyError (or,
    worse, silently dropped placements); naming the GUID and role makes the
    breakage diagnosable without guessing a replacement stem.
    """
    missing = [
        f"{role} ({cid})" for cid, role in required.items() if cid not in prefabs
    ]
    if missing:
        raise ValueError(
            "prefabs.db is missing required prefab classId(s): "
            + ", ".join(missing)
            + "; the game data may have changed, update the hardcoded GUID(s)"
        )


# Resolve the prefab root TechTag rather than mistaking a nested child for the parent object.
def root_tech(folder, cid):
    data = load_dump(folder)
    if not data:
        return ""
    monos = data[1]
    root = None
    for name, text, p in monos:
        if name == "PrefabIdentifier" and f'string classId = "{cid}"' in text:
            root = goid(text)
    for name, text, p in monos:
        if name == "TechTag" and root is not None and goid(text) == root:
            value = re.search(r"SInt32 type = (\d+)", text)
            if value:
                return w.enum(BASE / "evidence/TechType.cs").get(int(value[1]), "")
    return ""


def run():
    meta = json.loads((BASE / "data/metadata.json").read_text(encoding="utf-8-sig"))
    prefabs = database()
    by_path = {v: k for k, v in prefabs.items()}
    original = (BASE / "data/objects.bin").read_bytes()
    records = list(struct.iter_unpack("<fffII", original))
    ids = {e["id"]: i for i, e in enumerate(meta["types"])}
    seen = {(r[3], *[round(v, 1) for v in r[:3]]) for r in records}
    lang = w.jsonc(
        w.GAME / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json"
    )
    additions = []

    def add(cid, pos, source, name=None, tech=None, detail=None):
        if cid not in ids:
            require_prefabs(prefabs, {cid: name or "catalog placement"})
            if tech is None:
                stem = Path(prefabs[cid]).stem.lower()
                tech = ""
                for folder in ["capability-prefabs", "poi-targets", "tech-prefabs"]:
                    path = ROOT / "work" / folder / stem
                    if (path / "assets.xml").exists():
                        tech = root_tech(path, cid)
                        break
            ids[cid] = len(meta["types"])
            meta["types"].append(
                {
                    "id": cid,
                    "name": name
                    or lang.get(tech, Path(prefabs[cid]).stem.replace("_", " ")),
                    "prefab": prefabs[cid],
                    "tech": tech,
                }
            )
        entity = ids[cid]
        key = (entity, *[round(v, 1) for v in pos])
        if key in seen:
            return
        source = source.split(" → ")[0]
        if source not in meta["sources"]:
            meta["sources"].append(source)
        records.append((*pos, entity, meta["sources"].index(source)))
        seen.add(key)
        additions.append(
            {
                "entity_id": cid,
                "name": meta["types"][entity]["name"],
                "position_xyz": pos,
                "source": source,
                "detail": detail,
            }
        )

    # These sites were already recovered from full root-prefab transformation chains.
    for site in json.loads(
        (BASE / "data/overlay-sites.json").read_text(encoding="utf-8-sig")
    )["sites"]:
        if site["kind"] in ["PDA", "DataBox"]:
            add(
                by_path[site["prefab"]],
                site["position_xyz"],
                site["source"],
                site["name"],
                detail={
                    "site_id": site["id"],
                    "kind": site["kind"],
                    "properties": site["properties"],
                },
            )
    # The placed orange tablet is a dedicated prefab, not the craftable version.
    tablet = "58247109-68b9-411f-b90f-63461df9753a"
    if profile_from_metadata(meta).dedicated_tablet:
        require_prefabs(prefabs, {tablet: "placed orange tablet"})
        root_entity = next(
            e
            for e in meta["types"]
            if Path(e["prefab"]).stem.lower() == "deepgrandreefabandonedbase"
        )
        folder = ROOT / "work/poi-prefabs/deepgrandreefabandonedbase"
        transforms, monos = load_dump(folder)
        go_to_t = {t["m_GameObject"]["m_PathID"]: id for id, t in transforms.items()}
        root_go = next(
            goid(text)
            for name, text, p in monos
            if name == "PrefabIdentifier"
            and f'string classId = "{root_entity["id"]}"' in text
        )
        root_t = go_to_t[root_go]
        local = []
        for name, text, p in monos:
            if (
                name == "PrefabPlaceholder"
                and f'string prefabClassId = "{tablet}"' in text
            ):
                local.append(
                    (local_point(transforms, go_to_t[goid(text)], root_t), p.name)
                )
        if not (len(local) == 1):
            raise ValueError("Expected one authored orange tablet placeholder")
        sources = {
            meta["sources"][r[4]]
            for r in records
            if meta["types"][r[3]]["id"] == root_entity["id"]
        }
        done = set()

        def ingest(data, source):
            objects = w.decode_tree(data, source)
            transforms = w.TransformCache(objects)
            if source.startswith("BatchObjectsCache/"):
                batch = [int(v) for v in Path(source).stem.split("-")[-3:]]
                for o in objects.values():
                    if not o["parent"] and o["trs"]:
                        p, q, s = o["trs"]
                        o["trs"] = (
                            [
                                v * 160 + off
                                for v, off in zip(batch, w.ORIGIN)
                            ],
                            q,
                            s,
                        )
            for obj in objects.values():
                if obj["cid"] != root_entity["id"] or obj["id"] in done:
                    continue
                done.add(obj["id"])
                for position, path in local:
                    add(
                        tablet,
                        [round(v, 5) for v in w.point(obj, position, objects, cache=transforms)],
                        source,
                        lang["PrecursorKey_Orange"],
                        "PrecursorKey_Orange",
                        {
                            "root_id": obj["id"],
                            "root_prefab": root_entity["prefab"],
                            "placeholder_dump": str(folder / path),
                            "local_position": position,
                        },
                    )

        for src in sorted(sources):
            b = (w.BUILD / src).read_bytes()
            if src.startswith("BatchObjectsCache/"):
                ingest(b, src)
            else:
                m, p = w.msg(b, 0)
                h = w.fields(m)
                for _ in range(w.one(h, 2)):
                    m, p = w.msg(b, p)
                    f = w.fields(m)
                    for k in [3, 4, 5]:
                        n = w.one(f, k)
                        if n:
                            ingest(b[p : p + n], src)
                        p += n
                if not (p == len(b)):
                    raise ValueError('Unexpected game data: p == len(b)')
    (BASE / "data/metadata.json").write_text(
        json.dumps(meta, indent=2) + "\n", encoding="utf-8"
    )
    (BASE / "data/objects.bin").write_bytes(
        b"".join(struct.pack("<fffII", *r) for r in records)
    )
    report_path = BASE / "evidence/catalog-augmentation.json"
    previous = (
        json.loads(report_path.read_text(encoding="utf-8-sig"))["placements"]
        if report_path.exists()
        else []
    )
    report = {
        "method": "Expand previously extracted PDA/data-box prefab placeholders and the actual Deep Grand Reef orange tablet placeholder through serialized transforms. Original type and placement indices retained.",
        "placements": previous + additions,
        "game_sources_sha256": {
            str(w.GAME / "StreamingAssets/SNUnmanagedData/prefabs.db"): hashlib.sha256(
                (w.GAME / "StreamingAssets/SNUnmanagedData/prefabs.db").read_bytes()
            ).hexdigest()
        },
    }
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(
        "Added",
        len(additions),
        "placements; types",
        len(meta["types"]),
        "placements",
        len(records),
    )
    print([a for a in additions if a["entity_id"] == tablet])


if __name__ == "__main__":
    run()
