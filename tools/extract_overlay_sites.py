"""Extract recorded overlay anchors and PDA/databox placeholders embedded in wreck/base prefabs.

Run after AssetStudio --load-all -m dump -g none -f pathID --export-asset-list xml
exports root bundles to work/poi-prefabs/<stem> and target PDA/databox bundles to
work/poi-targets/<stem>. Reads only game files; no web or save data.
"""

from pathlib import Path
from game_layout import bundle_dir
import json, re, struct, collections, hashlib, xml.etree.ElementTree as ET
import extract_world as w
from dump_parse import goid
from prefab_dump import prefab_stem

BASE = Path(__file__).resolve().parents[1]
ROOT = BASE
BUILD = w.BUILD


def kind(path):
    p = path.lower()
    if "/environment/" in p and "thermalvent" in p:
        return "ThermalVent"
    if "/environment/" in p and Path(p).stem in ["geyser", "geysershort"]:
        return "Geyser"
    if "/pdas/" in p or "/abandonedbase pda/" in p or "_pda" in Path(p).stem:
        return "PDA"
    if "/databoxes/" in p:
        return "DataBox"
    return None


# Follow the exported transform chain to place nested prefab objects in the correct coordinate frame.
def local_point(transforms, tid, root):
    v = [0.0, 0.0, 0.0]
    seen = set()
    while tid != root:
        if not (tid not in seen):
            raise ValueError('Unexpected game data: tid not in seen')
        seen.add(tid)
        if tid not in transforms:
            raise ValueError(f"Transform {tid} missing from dump index")
        t = transforms[tid]
        if not (t["m_Father"]["m_FileID"] == 0):
            raise ValueError('Unexpected game data: t["m_Father"]["m_FileID"] == 0')
        q = [t["m_LocalRotation"][k] for k in "XYZW"]
        scale = [t["m_LocalScale"][k] for k in "XYZ"]
        p = [t["m_LocalPosition"][k] for k in "XYZ"]
        v = [a + b for a, b in zip(w.rotate(q, [a * b for a, b in zip(v, scale)]), p)]
        tid = t["m_Father"]["m_PathID"]
        if not (tid):
            raise ValueError('Unexpected game data: tid')
    return v


def load_dump(folder):
    if not (folder / "assets.xml").exists():
        return None
    xml = list(ET.parse(folder / "assets.xml").getroot())
    if not (len({e.findtext("Source") for e in xml}) == 1):
        raise ValueError("Path IDs must be source-scoped")
    transforms = {}
    monos = []
    for e in xml:
        p = folder / (e.findtext("PathID") + ".txt")
        if e.findtext("Type") == "Transform":
            t = json.loads(p.read_text(encoding="utf-8-sig"))
            if not (t["m_GameObject"]["m_FileID"] == 0):
                raise ValueError('Unexpected game data: t["m_GameObject"]["m_FileID"] == 0')
            transforms[t["m_PathID"]] = t
        elif e.findtext("Type") == "MonoBehaviour":
            monos.append((e.findtext("Name"), p.read_text(encoding="utf-8-sig"), p))
    return transforms, monos


def run():
    META = json.loads((BASE / "data/metadata.json").read_text(encoding="utf-8-sig"))
    pb = w.GAME / "StreamingAssets/SNUnmanagedData/prefabs.db"
    b = pb.read_bytes()
    n = int.from_bytes(b[:4], "little")
    offset = 4
    prefabs = {}
    for _ in range(n):
        key, offset = w.msg(b, offset)
        value, offset = w.msg(b, offset)
        prefabs[key.decode()] = value.decode()
    enum = w.enum(BASE / "evidence/TechType.cs")
    lang = w.jsonc(
        w.GAME / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json"
    )
    used = {pb, w.GAME / "Managed/Assembly-CSharp.dll"}
    templates = {}
    root_cids = {e["id"]: e for e in META["types"]}
    target_cache = {}

    def properties(cid):
        if cid in target_cache:
            return target_cache[cid]
        folder = ROOT / "work/poi-targets" / prefab_stem(prefabs[cid])
        data = load_dump(folder)
        props = {}
        if data:
            used.add(folder / "assets.xml")
            for name, text, p in data[1]:
                if name == "DataboxSpawner":
                    value = re.search(r"SInt32 spawnTechType = (\d+)", text)
                    tech = enum[int(value[1])] if value else ""
                    props.update(
                        {
                            "Blueprint": lang.get(tech, tech),
                            "TechType": tech,
                            "Spawn rule": "Only while this blueprint is unknown",
                        }
                    )
                    used.add(p)
                elif name == "BlueprintHandTarget":
                    value = re.search(r"SInt32 unlockTechType = (\d+)", text)
                    tech = enum[int(value[1])] if value else ""
                    props.update(
                        {
                            "Blueprint": lang.get(tech, tech),
                            "TechType": tech,
                            "Interaction": "Unlocks blueprint; redundant unlocks yield titanium",
                        }
                    )
                    used.add(p)
                elif name == "Geyser":
                    # Serialized damage is fire damage per second
                    # while erupting (OnTriggerStay, damage * dt).
                    damage = re.search(r"float damage = ([\d.eE+-]+)", text)
                    if damage:
                        props["Damage"] = f"{float(damage[1]):g} Fire per Second While Erupting"
                        used.add(p)
                elif name == "StoryHandTarget":
                    key = re.search(r'string key = "([^"]+)"', text)
                    if key:
                        props["Story log key"] = key[1]
                        used.add(p)
        target_cache[cid] = props
        return props

    for cid, entity in root_cids.items():
        folder = ROOT / "work/poi-prefabs" / prefab_stem(entity["prefab"])
        data = load_dump(folder)
        if not data:
            continue
        transforms, monos = data
        go_to_t = {t["m_GameObject"]["m_PathID"]: id for id, t in transforms.items()}
        root_go = None
        for name, text, p in monos:
            if name == "PrefabIdentifier" and f'string classId = "{cid}"' in text:
                root_go = goid(text)
                used.add(p)
        if root_go is None:
            continue
        if root_go not in go_to_t:
            raise ValueError(
                f"Root GameObject {root_go} has no Transform in {folder}"
            )
        rt = go_to_t[root_go]
        targets = []
        for name, text, p in monos:
            if name != "PrefabPlaceholder":
                continue
            mc = re.search(r'string prefabClassId = "([^"]+)"', text)
            if not mc or mc[1] not in prefabs:
                continue
            child = mc[1]
            k = kind(prefabs[child])
            if k not in ["PDA", "DataBox"]:
                continue
            placeholder_go = goid(text)
            if placeholder_go not in go_to_t:
                raise ValueError(
                    f"Placeholder GameObject {placeholder_go} has no "
                    f"Transform in {folder}"
                )
            tid = go_to_t[placeholder_go]
            position = local_point(transforms, tid, rt)
            targets.append(
                dict(
                    kind=k,
                    child_id=child,
                    prefab=prefabs[child],
                    local=position,
                    placeholder=tid,
                    properties=properties(child),
                )
            )
            used.add(p)
        if targets:
            templates[cid] = targets
            used.add(folder / "assets.xml")
    sites = []
    positions = list(
        struct.iter_unpack("<fffII", (BASE / "data/objects.bin").read_bytes())
    )
    for i, (x, y, z, entity, source) in enumerate(positions):
        e = META["types"][entity]
        k = kind(e["prefab"])
        if k:
            sites.append(
                dict(
                    id=f"object:{i}",
                    kind=k,
                    name=e["name"],
                    position_xyz=[x, y, z],
                    prefab=e["prefab"],
                    source=META["sources"][source],
                    properties=properties(e["id"]) if k in ["PDA", "DataBox", "Geyser"] else {},
                    object_index=i,
                )
            )
    sources = {
        META["sources"][p[4]]
        for p in positions
        if META["types"][p[3]]["id"] in templates
    }
    seen = set()
    roots = 0

    def ingest(data, src):
        nonlocal roots
        objects = w.decode_tree(data, src)
        transforms = w.TransformCache(objects)
        if src.startswith("BatchObjectsCache/"):
            batch = [int(v) for v in Path(src).stem.split("-")[-3:]]
            for obj in objects.values():
                if not obj["parent"] and obj["trs"]:
                    p, q, scale = obj["trs"]
                    obj["trs"] = (
                        [v * 160 + off for v, off in zip(batch, w.ORIGIN)],
                        q,
                        scale,
                    )
        for obj in objects.values():
            if obj["cid"] not in templates or obj["id"] in seen:
                continue
            seen.add(obj["id"])
            roots += 1
            for template in templates[obj["cid"]]:
                pos = w.point(obj, template["local"], objects, cache=transforms)
                name = Path(template["prefab"]).stem.replace("_", " ")
                if template["kind"] == "DataBox":
                    name = "Data Box – " + template["properties"].get("Blueprint", name)
                sites.append(
                    dict(
                        id=f"{obj['id']}:{template['placeholder']}",
                        kind=template["kind"],
                        name=name,
                        position_xyz=[round(v, 5) for v in pos],
                        prefab=template["prefab"],
                        source=src + " → " + root_cids[obj["cid"]]["prefab"],
                        properties=template["properties"],
                    )
                )

    for src in sorted(sources):
        p = BUILD / src
        used.add(p)
        b = p.read_bytes()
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
    # Avoid double pins where serialized standalone and prefab-expanded anchors coincide.
    dedup = {}
    for s in sites:
        dedup.setdefault(
            (s["kind"], s["prefab"], *[round(v, 1) for v in s["position_xyz"]]), s
        )
    sites = list(dedup.values())
    sites.sort(key=lambda s: s["id"])
    report = dict(
        counts=dict(collections.Counter(s["kind"] for s in sites)),
        root_prefabs_expanded=len(templates),
        placed_roots_expanded=roots,
        limits=[
            "Authored anchors, not live-save presence or collected state. DataboxSpawner only creates a box while its blueprint is unknown.",
            "PrefabPlaceholder spawn restrictions and active-state changes are not simulated.",
            "Only recorded standalone objects and expanded wreck/lifepod/abandoned-base prefab placeholders are included; arbitrary nested runtime objects are not promised.",
        ],
    )
    (BASE / "data/overlay-sites.json").write_text(
        json.dumps({"sites": sites, "provenance": report}, indent=2) + "\n",
        encoding="utf-8",
    )
    for p in list(used):
        if p.name == "assets.xml":
            bundle = next(
                (bundle_dir(w.GAME)).glob(p.parent.name + ".prefab_*.bundle"), None
            )
            if bundle:
                used.add(bundle)
    report["source_sha256"] = {
        str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(used)
    }
    (BASE / "evidence/overlay-sites-extraction.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )
    print(
        json.dumps({k: v for k, v in report.items() if k != "source_sha256"}, indent=2)
    )


if __name__ == "__main__":
    run()
