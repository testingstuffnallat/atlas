#!/usr/bin/env python3
"""Extract alien arch destinations and Lost River brine volumes from the selected game.

Prefab root transforms are replaced by serialized world-instance transforms. Child
transforms and collider geometry are retained. Arch destinations are authored world
coordinates (PrecursorTeleporter.TeleportRoutine); no links are guessed from names.
Only local game inputs are read. The output is optional for older Atlas caches.
"""

from pathlib import Path
import argparse, hashlib, json, math, os, re, struct
import xml.etree.ElementTree as ET
from fs_utils import ensure_dir
from transforms import rotate
from prefab_dump import prefab_stem


def pointer(text, field):
    match = re.search(
        r"PPtr<[^>]+> "
        + re.escape(field)
        + r"\s+int m_FileID = (-?\d+)\s+SInt64 m_PathID = (-?\d+)",
        text,
    )
    if not match:
        return None
    if int(match[1]) != 0:
        raise ValueError("External pointer requires a source resolver: " + field)
    return int(match[2])


def vector(text, field):
    match = re.search(
        r"Vector3 "
        + re.escape(field)
        + r"\s+float x = ([^\n]+)\s+float y = ([^\n]+)\s+float z = ([^\n]+)",
        text,
    )
    if not match:
        raise ValueError("Missing vector " + field)
    return [float(v) for v in match.groups()]


def local_point(transforms, tid, root, value):
    """Apply child TRS up to, but excluding, the replaced prefab root TRS."""
    value = list(value)
    seen = set()
    while tid != root:
        if tid in seen or tid not in transforms:
            raise ValueError("Invalid prefab transform chain")
        seen.add(tid)
        t = transforms[tid]
        q = [t["m_LocalRotation"][k] for k in "XYZW"]
        scale = [t["m_LocalScale"][k] for k in "XYZ"]
        p = [t["m_LocalPosition"][k] for k in "XYZ"]
        value = [
            a + b for a, b in zip(rotate(q, [a * b for a, b in zip(value, scale)]), p)
        ]
        if t["m_Father"]["m_FileID"] != 0:
            raise ValueError("External transform parent")
        tid = t["m_Father"]["m_PathID"]
    return value


def collider(raw):
    """Unity 2019 BoxCollider's fixed 52-byte layout: owner, material, flags, size, centre.

    Reject other versions instead of interpreting unknown collider bytes as geometry.
    Unity serializes size XYZ then centre XYZ after the aligned trigger/enabled flags.
    """
    if len(raw) != 52:
        raise ValueError("Unsupported BoxCollider serialized layout")
    file_id, go = struct.unpack_from("<iq", raw)
    size = struct.unpack_from("<3f", raw, 28)
    center = struct.unpack_from("<3f", raw, 40)
    if (
        file_id
        or any(not math.isfinite(v) for v in (*size, *center))
        or any(v <= 0 for v in size)
    ):
        raise ValueError("Invalid BoxCollider geometry")
    return go, size, center, bool(raw[24]), bool(raw[25])


def box_corners(size, center):
    return [
        [center[j] + size[j] * (0.5 if mask & (1 << j) else -0.5) for j in range(3)]
        for mask in range(8)
    ]


def selected_path(path):
    lower = path.lower()
    return (
        "/environment/" in lower and "teleporter" in lower
    ) or "/atmosphere/lostriver/" in lower


def load_template(folder, cid, only=None):
    records = list(ET.parse(folder / "assets.xml").getroot())
    sources = {e.findtext("Source") for e in records}
    if len(sources) != 1:
        raise ValueError("Expected source-scoped prefab export: " + str(folder))
    transforms = {}
    monos = []
    boxes = {}
    for record in records:
        path = folder / (record.findtext("PathID") + ".txt")
        kind = record.findtext("Type")
        name = record.findtext("Name")
        if kind == "Transform":
            t = json.loads(path.read_text(encoding="utf-8-sig"))
            transforms[t["m_PathID"]] = t
        elif kind == "MonoBehaviour":
            monos.append(
                (
                    name,
                    path.read_text(encoding="utf-8-sig").replace("\r\n", "\n"),
                    record.findtext("PathID"),
                )
            )
        elif kind == "BoxCollider":
            boxes[int(record.findtext("PathID"))] = (
                folder / "raw" / (record.findtext("PathID") + ".dat")
            )
    roots = [
        pointer(text, "m_GameObject")
        for name, text, _ in monos
        if name == "PrefabIdentifier" and f'string classId = "{cid}"' in text
    ]
    if len(roots) != 1:
        raise ValueError("Cannot identify one prefab root for " + cid)
    go_to_t = {t["m_GameObject"]["m_PathID"]: tid for tid, t in transforms.items()}
    root = go_to_t[roots[0]]
    arches = []
    brine = []
    acidic = []
    for name, text, pathid in monos:
        if name == "PrecursorTeleporter" and only != "brine-pools":
            key = re.search(r'string teleporterIdentifier = "([^"]*)"', text)
            tid = go_to_t[pointer(text, "m_GameObject")]
            fx = pointer(text, "portalFxSpawnPoint")
            if fx in transforms:
                tid = fx
            arches.append(
                dict(
                    id=pathid,
                    position=local_point(transforms, tid, root, [0, 0, 0]),
                    destination_xyz=vector(text, "warpToPos"),
                    identifier=key[1] if key else "",
                    always_on=bool(re.search(r"bool alwaysOn = True", text)),
                )
            )
        elif name == "AcidicBrineDamageTrigger" and only != "alien-arch-links":
            acidic.append(pointer(text, "box"))
    # Acid triggers are exact hazardous bounds. Non-acidic pool volumes (e.g. Tree Cove)
    # use their authored atmosphere collider, and are labelled as atmosphere bounds.
    if only == "alien-arch-links":
        chosen = []
    elif acidic:
        chosen = [(bid, True, "AcidicBrineDamageTrigger.box") for bid in acidic]
    else:
        chosen = []
        for name, text, _ in monos:
            if name != "AtmosphereVolume":
                continue
            biome = re.search(r'string overrideBiome = "([^"]+)"', text)
            if not biome or not re.search(r"(Lake|Water|Pool|Stream)", biome[1]):
                continue
            go = pointer(text, "m_GameObject")
            for bid, raw in boxes.items():
                if raw.is_file() and collider(raw.read_bytes())[0] == go:
                    chosen.append((bid, False, "AtmosphereVolume collider"))
    for bid, acid, source in chosen:
        raw = boxes.get(bid)
        if raw is None or not raw.is_file():
            raise ValueError("Missing brine collider export")
        go, size, center, trigger, enabled = collider(raw.read_bytes())
        if not enabled:
            continue
        tid = go_to_t[go]
        corners = [
            local_point(transforms, tid, root, p) for p in box_corners(size, center)
        ]
        brine.append(
            dict(
                id=str(bid),
                corners=corners,
                acidic=acid,
                bounds_source=source,
                trigger=trigger,
                # AcidicBrineDamage applies 10 acid every second
                # while inside a trigger; non-acidic pools deal none.
                damage_per_second=10.0 if acid else None,
                damage_type="Acid" if acid else None,
            )
        )
    return dict(arches=arches, brine=brine)


def split_document(result, only):
    """Partition world features into one format-v2 section shape."""
    provenance = (
        {"provenance": result["provenance"]}
        if isinstance(result.get("provenance"), dict)
        else {}
    )
    if only == "alien-arch-links":
        return {
            "schema_version": result.get("schema_version", 1),
            "arches": result.get("arches") or [],
            **provenance,
        }
    if only == "brine-pools":
        return {
            "schema_version": result.get("schema_version", 1),
            "brine_pools": result.get("brine_pools") or [],
            **provenance,
        }
    return result


DUMP_OPTIONS = [
    "-m", "dump", "--load-all", "-g", "none", "-f", "pathID",
    "--export-asset-list", "xml",
]


def marker_valid(folder, dump_key):
    """True when a retained world-features dump is provably current.

    Marker existence alone once skipped re-export forever: game or
    tool updates served stale dumps, and a listing-only dump raised
    identically on every rerun until manual deletion.  The marker
    now records the ExportCache key of the dump request and the
    BoxCollider ids whose raw geometry was exported; it validates
    only when the key still matches, the asset list parses, every
    Transform/MonoBehaviour file load_template reads exists, and
    every raw collider file is present.  Legacy ``{}`` markers
    fail and re-export once through the cache.
    """
    folder = Path(folder)
    try:
        marker = json.loads(
            (folder / "complete.json").read_text(encoding="utf-8-sig")
        )
        records = list(ET.parse(folder / "assets.xml").getroot())
    except (OSError, ValueError, ET.ParseError):
        return False
    if not isinstance(marker, dict) or marker.get("dump_key") != dump_key:
        return False
    box_ids = [
        e.findtext("PathID") for e in records
        if e.findtext("Type") == "BoxCollider"
    ]
    if marker.get("box_colliders") != box_ids:
        return False
    for record in records:
        if record.findtext("Type") in ("Transform", "MonoBehaviour"):
            if not (folder / (record.findtext("PathID") + ".txt")).is_file():
                return False
    return all(
        (folder / "raw" / (ident + ".dat")).is_file() for ident in box_ids
    )


def run(args):
    only = getattr(args, "only", None)
    if only not in (None, "alien-arch-links", "brine-pools"):
        raise ValueError("Unknown world-features split: " + str(only))
    os.environ["ATLAS_GAME_ROOT"] = str(args.game)
    import extract_world as world
    from game_layout import bundle_dir

    meta = json.loads((args.data / "metadata.json").read_text(encoding="utf-8-sig"))
    targets = {e["id"]: e for e in meta["types"] if selected_path(e["prefab"])}
    ensure_dir(args.work, parents=True, exist_ok=True)
    bundles = bundle_dir(args.game)
    used = set()

    # Unfiltered load-all dump: load_template reads Transform and
    # MonoBehaviour files plus BoxCollider listing/raw geometry.
    from asset_export_cache import ExportCache, cache_key

    cache = ExportCache(
        args.work.parent / "asset-export-cache",
        args.dotnet,
        args.assetstudio,
        args.game / "Managed",
    )
    by_stem = {}
    for bundle in bundles.glob("*.prefab_*.bundle"):
        by_stem.setdefault(bundle.name.split(".prefab_")[0].lower(), []).append(
            bundle
        )
    pending = {}
    for cid, entity in targets.items():
        stem = prefab_stem(entity["prefab"])
        matches = by_stem.get(stem, [])
        if len(matches) != 1:
            raise ValueError("Expected one prefab bundle: " + stem)
        used.add(matches[0])
        folder = args.work / stem
        dump_key = cache_key(matches[0], DUMP_OPTIONS, cache.extra)
        if not marker_valid(folder, dump_key):
            pending[cid] = (stem, matches[0], folder, dump_key)
    if pending:
        jobs = [
            dict(
                source=bundle,
                destination=folder,
                options=DUMP_OPTIONS,
                stem=stem,
                log=folder.parent / (stem + ".log"),
            )
            for stem, bundle, folder, _key in pending.values()
        ]
        identified = cache.export_many(jobs)
        raw_jobs = []
        for stem, bundle, folder, _key in pending.values() if only != "alien-arch-links" else []:
            ids = [
                e.findtext("PathID")
                for e in ET.parse(folder / "assets.xml").getroot()
                if e.findtext("Type") == "BoxCollider"
            ]
            if ids:
                raw_jobs.append(
                    dict(
                        source=bundle,
                        destination=folder / "raw",
                        options=[
                            "-m",
                            "exportRaw",
                            "--load-all",
                            "--filter-by-pathid",
                            ",".join(ids),
                            "-g",
                            "none",
                            "-f",
                            "pathID",
                        ],
                        stem=stem,
                        source_name=identified.get(folder),
                        filter_ids=ids,
                        log=folder.parent / (stem + ".log"),
                    )
                )
        if raw_jobs:
            cache.export_many(raw_jobs)
        # Arch-only runs skipped the raw collider export, so they
        # must not mark folders complete for a later brine run.
        if only != "alien-arch-links":
            for stem, bundle, folder, dump_key in pending.values():
                box_ids = [
                    e.findtext("PathID")
                    for e in ET.parse(folder / "assets.xml").getroot()
                    if e.findtext("Type") == "BoxCollider"
                ]
                (folder / "complete.json").write_text(
                    json.dumps(
                        {"dump_key": dump_key, "box_colliders": box_ids}
                    ),
                    encoding="utf-8",
                )
    # Target selection stays the union in split modes: a prefab
    # matched for one part could in principle carry the other, so
    # only derivation (not census) is guarded by ``only``.
    templates = {
        cid: load_template(
            args.work / prefab_stem(entity["prefab"]), cid, only=only
        )
        for cid, entity in targets.items()
    }
    templates = {cid: v for cid, v in templates.items() if v["arches"] or v["brine"]}
    # Read the same serialized source trees as the object import, retaining instance TRS.
    records = list(
        struct.iter_unpack("<fffII", (args.data / "objects.bin").read_bytes())
    )
    sources = {
        meta["sources"][source]
        for _, _, _, entity, source in records
        if meta["types"][entity]["id"] in templates
    }
    arches = []
    brine = []
    seen = set()

    def ingest(data, source):
        objects = world.decode_tree(data, source)
        if source.startswith("BatchObjectsCache/"):
            batch = [int(v) for v in Path(source).stem.split("-")[-3:]]
            for obj in objects.values():
                if not obj["parent"] and obj["trs"]:
                    _, q, s = obj["trs"]
                    obj["trs"] = (
                        [v * 160 + off for v, off in zip(batch, world.ORIGIN)],
                        q,
                        s,
                    )
        for obj in objects.values():
            if obj["cid"] not in templates or obj["id"] in seen:
                continue
            seen.add(obj["id"])
            template = templates[obj["cid"]]
            entity = targets[obj["cid"]]
            for arch in template["arches"] if only != "brine-pools" else []:
                p = world.point(obj, arch["position"], objects)
                arches.append(
                    dict(
                        id=obj["id"] + ":" + arch["id"],
                        name=Path(entity["prefab"]).stem.replace("_", " "),
                        position_xyz=p,
                        destination_xyz=arch["destination_xyz"],
                        identifier=arch["identifier"],
                        always_on=arch["always_on"],
                        prefab=entity["prefab"],
                        source=source,
                    )
                )
            for pool in template["brine"] if only != "alien-arch-links" else []:
                corners = [world.point(obj, p, objects) for p in pool["corners"]]
                brine.append(
                    dict(
                        id=obj["id"] + ":" + pool["id"],
                        name=Path(entity["prefab"]).stem.replace("_", " "),
                        corners_xyz=corners,
                        acidic=pool["acidic"],
                        bounds_source=pool["bounds_source"],
                        damage_per_second=pool.get("damage_per_second"),
                        damage_type=pool.get("damage_type"),
                        prefab=entity["prefab"],
                        source=source,
                    )
                )

    from game_world import world_dir

    build = world_dir(args.game)
    for source in sorted(sources):
        path = build / source
        used.add(path)
        data = path.read_bytes()
        if source.startswith("BatchObjectsCache/"):
            ingest(data, source)
        else:
            m, p = world.msg(data, 0)
            header = world.fields(m)
            for _ in range(world.one(header, 2)):
                m, p = world.msg(data, p)
                f = world.fields(m)
                for k in [3, 4, 5]:
                    n = world.one(f, k)
                    if n:
                        ingest(data[p : p + n], source)
                    p += n
            if p != len(data):
                raise ValueError("Incomplete source tree")
    # Build-cache duplicates can repeat the same arch under separate serialized IDs.
    # Preserve one physical location and its authored destination instead of drawing stacked pins.
    arches = list(
        {
            (
                # TeleporterManager matches identifiers
                # OrdinalIgnoreCase, so dedup does too.
                a["identifier"].lower(),
                tuple(round(v, 2) for v in a["position_xyz"]),
                tuple(round(v, 2) for v in a["destination_xyz"]),
            ): a
            for a in arches
        }.values()
    )
    exits = []
    for arch in arches if only != "brine-pools" else []:
        nearest = min(
            (other for other in arches if other["id"] != arch["id"]),
            key=lambda other: sum(
                (a - b) ** 2
                for a, b in zip(arch["destination_xyz"], other["position_xyz"])
            ),
            default=None,
        )
        if nearest and math.dist(arch["destination_xyz"], nearest["position_xyz"]) < 40:
            arch["destination_arch_id"] = nearest["id"]
        else:
            # The target position is explicit even if its separate arch prefab is absent from
            # the streamed object cache. Label this as an exit, not as a recovered arch model.
            endpoint = dict(
                id=arch["id"] + ":exit",
                name="Arch Exit – " + arch["identifier"],
                position_xyz=arch["destination_xyz"],
                identifier=arch["identifier"],
                endpoint_only=True,
                prefab=arch["prefab"],
                source="PrecursorTeleporter.warpToPos → " + arch["source"],
            )
            arch["destination_arch_id"] = endpoint["id"]
            exits.append(endpoint)
    arches.extend(exits)
    result = dict(
        schema_version=1,
        arches=sorted(arches, key=lambda a: a["id"]),
        brine_pools=sorted(brine, key=lambda a: a["id"]),
        provenance=dict(
            arches="PrecursorTeleporter.warpToPos is used directly as world coordinates by TeleportRoutine.",
            endpoints="Arches lacking a recovered opposite prefab retain an explicit authored exit point; no reverse destination is inferred.",
            brine="Authored transformed BoxCollider bounds. Acidic pools use AcidicBrineDamageTrigger.box; non-acidic pools use the atmosphere volume. Bounds describe triggers/atmospheres, not detailed visible fluid meshes.",
        ),
    )
    ensure_dir(args.output.parent, parents=True, exist_ok=True)
    document = split_document(result, only)
    args.output.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
    report = dict(
        arches=len(arches),
        links=sum("destination_xyz" in a for a in arches),
        destination_only_endpoints=len(exits),
        brine_pools=len(brine),
        acidic_pools=sum(p["acidic"] for p in brine),
        source_sha256={
            str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(used)
        },
    )
    (args.work / "extraction-report.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )
    print(json.dumps({k: v for k, v in report.items() if k != "source_sha256"}))
    return document


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ["game", "data", "work", "output", "assetstudio", "dotnet"]:
        p.add_argument("--" + key, type=Path, required=False)
    p.add_argument("--only", choices=("alien-arch-links", "brine-pools"))
    p.add_argument("--split-from", type=Path)
    args = p.parse_args()
    if args.split_from:
        if not args.only or not args.output:
            p.error("--split-from needs --only and --output")
        result = json.loads(args.split_from.read_text(encoding="utf-8-sig"))
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(split_document(result, args.only), indent=2) + "\n", encoding="utf-8")
        return
    if not all((args.game, args.data, args.work, args.output, args.assetstudio, args.dotnet)):
        p.error("game, data, work, output, assetstudio and dotnet are required")
    run(args)


if __name__ == "__main__":
    main()
