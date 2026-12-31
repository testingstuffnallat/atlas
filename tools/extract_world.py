"""Offline decoder derived from the supplied game's ILSpy-decompiled serializers."""

from pathlib import Path
from game_layout import game_root
from game_profile import profile_for_game_root
from game_world import origin, world_dir
import struct, json, re, math, collections, os, sys
from dump_parse import jsonc
from fs_utils import ensure_dir
from transforms import rotate

GAME = game_root()
BASE = Path(__file__).resolve().parents[1]
OUT = BASE / "data"
BUILD = world_dir(GAME)
ORIGIN = origin(GAME)
EVIDENCE = BASE / "evidence"


def var(b, p):
    n = 0
    s = 0
    while True:
        c = b[p]
        p += 1
        n |= (c & 127) << s
        if c < 128:
            return n, p
        s += 7
        if s > 70:
            raise ValueError("varint")


def msg(b, p):
    n, p = var(b, p)
    end = p + n
    if end > len(b):
        raise ValueError("truncated message")
    return b[p:end], end


def fields(b):
    d = collections.defaultdict(list)
    p = 0
    while p < len(b):
        tag, p = var(b, p)
        k, w = tag >> 3, tag & 7
        if w == 0:
            v, p = var(b, p)
        elif w == 2:
            v, p = msg(b, p)
        elif w == 5:
            v = struct.unpack_from("<f", b, p)[0]
            p += 4
        elif w == 1:
            v = b[p : p + 8]
            p += 8
        else:
            raise ValueError("wire " + str(w))
        d[k].append(v)
    return d


def one(d, k, default=0):
    return d.get(k, [default])[-1]


def text(d, k):
    return one(d, k, b"").decode()


def vec(b, n=3, defaults=None):
    f = fields(b)
    return [one(f, i + 1, defaults[i] if defaults else 0) for i in range(n)]


def _rotation_matrix(q):
    x, y, z, w = q
    return (
        (1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w)),
        (2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w)),
        (2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)),
    )


class TransformCache:
    """Memoised world affine transform per object in one decoded tree.

    point() previously recursed the whole parent chain for every object and
    every slot (1M+ slots). Composing each object's world matrix once makes
    each lookup a single matrix-vector product. Results are rounded to
    3-5 decimals by callers; composition order differences are far below
    that. Cycle/missing-parent/missing-transform errors match point().
    """

    def __init__(self, objects):
        self.objects = objects
        self.cache = {}

    def world(self, obj):
        cached = self.cache.get(obj["id"])
        if cached is not None:
            return cached
        chain = []
        seen = set()
        current = obj
        while current["id"] not in self.cache:
            if current["id"] in seen:
                raise ValueError("parent cycle")
            seen.add(current["id"])
            if current["trs"] is None:
                raise ValueError("missing transform")
            chain.append(current)
            if not current["parent"]:
                break
            if current["parent"] not in self.objects:
                raise ValueError("missing parent")
            current = self.objects[current["parent"]]
        # Compose from the root down so parents are cached before children.
        matrix, offset = self.cache.get(
            chain[-1]["parent"], (((1, 0, 0), (0, 1, 0), (0, 0, 1)), (0, 0, 0))
        ) if chain[-1]["parent"] else (((1, 0, 0), (0, 1, 0), (0, 0, 1)), (0, 0, 0))
        for node in reversed(chain):
            position, quaternion, scale = node["trs"]
            rotation = _rotation_matrix(quaternion)
            local = tuple(
                tuple(rotation[row][col] * scale[col] for col in range(3))
                for row in range(3)
            )
            composed = tuple(
                tuple(
                    sum(matrix[row][k] * local[k][col] for k in range(3))
                    for col in range(3)
                )
                for row in range(3)
            )
            shifted = tuple(
                sum(matrix[row][k] * position[k] for k in range(3)) + offset[row]
                for row in range(3)
            )
            matrix, offset = composed, shifted
            self.cache[node["id"]] = (matrix, offset)
        return self.cache[obj["id"]]

    def point(self, obj, v):
        matrix, offset = self.world(obj)
        return [
            sum(matrix[row][k] * v[k] for k in range(3)) + offset[row]
            for row in range(3)
        ]


def point(obj, v, objects, seen=None, cache=None):
    if cache is not None:
        return cache.point(obj, v)
    seen = set() if seen is None else seen
    if obj["id"] in seen:
        raise ValueError("parent cycle")
    seen.add(obj["id"])
    if obj["trs"] is None:
        raise ValueError("missing transform")
    p, q, s = obj["trs"]
    v = rotate(q, [a * b for a, b in zip(v, s)])
    v = [a + b for a, b in zip(v, p)]
    if obj["parent"]:
        if obj["parent"] not in objects:
            raise ValueError("missing parent")
        return point(objects[obj["parent"]], v, objects, seen)
    return v


# Decode authored object trees and retain parent transforms for later world-coordinate expansion.
def decode_tree(b, source):
    p = 0
    h, p = msg(b, p)
    h = fields(h)
    if not (one(h, 1) == 1369164567 and one(h, 2) == 4):
        raise ValueError('Unexpected game data: one(h, 1) == 1369164567 and one(h, 2) == 4')
    h, p = msg(b, p)
    count = one(fields(h), 1)
    objects = {}
    for _ in range(count):
        m, p = msg(b, p)
        d = fields(m)
        o = dict(
            id=text(d, 6),
            cid=text(d, 7),
            parent=text(d, 8),
            trs=None,
            slots=[],
            slot=None,
            components={},
        )
        m, p = msg(b, p)
        nc = one(fields(m), 1)
        for _ in range(nc):
            m, p = msg(b, p)
            typ = text(fields(m), 1)
            m, p = msg(b, p)
            if typ in ["LargeWorldBatchRoot", "AtmosphereVolume"]:
                o["components"][typ] = fields(m)
            if typ == "UnityEngine.Transform":
                f = fields(m)
                o["trs"] = (
                    vec(one(f, 1, b"")),
                    vec(one(f, 2, b""), 4, [0, 0, 0, 1]),
                    vec(one(f, 3, b""), 3, [1, 1, 1]),
                )
            elif typ == "EntitySlotsPlaceholder":
                o["slots"] = [fields(v) for v in fields(m).get(2, [])]
            elif typ == "EntitySlot":
                o["slot"] = fields(m)
        objects[o["id"]] = o
    if not (p == len(b)):
        raise ValueError((p, len(b)))
    return objects


def cache_tree_bytes(folder, b):
    """Raw authored-tree payloads in one cache file.

    BatchObjectsCache files are a single tree. CellsCache files are a
    versioned container (header field 1 = version, field 2 = cell
    count) whose per-cell fields 3/4/5 length-prefix embedded trees;
    feeding a whole CellsCache file to decode_tree fails its header
    check. Returns (tree payloads, stats dict).
    """
    if folder == "BatchObjectsCache":
        return [b], {}
    m, p = msg(b, 0)
    h = fields(m)
    if one(h, 1) < 9:
        raise ValueError(f"Unsupported CellsCache version {one(h, 1)}")
    stats = {}
    if one(h, 1) > 10:
        stats[f"cells_cache_version_{one(h, 1)}"] = 1
    trees = []
    for _ in range(one(h, 2)):
        m, p = msg(b, p)
        f = fields(m)
        for k in [3, 4, 5]:
            n = one(f, k)
            if n:
                trees.append(b[p : p + n])
            p += n
    if p != len(b):
        stats["cells_cache_trailing_bytes"] = len(b) - p
    return trees, stats



def enum(path):
    return {
        int(n): name
        for name, n in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)", path.read_text(encoding="utf-8-sig"), re.M
        )
    }


# Placed objects with these classIds are dropped from the point catalog.
# Their identity is unknown (no comment or test recorded why they were
# excluded, and guessing a prefab stem would risk excluding the wrong
# thing), so instead of silently skipping them, _ingest_tree counts them
# per classId in stats and run() resolves them against prefabs.db into
# extraction-report.json, where a human can identify them from real data.
_EXCLUDED_CIDS = {
    "55d7ab35-de97-4d95-af6c-ac8d03bb54ca",
    "a73f17b9-2607-467a-95b9-b24bd0f65e69",
}


# Placed AtmosphereVolume instances are the authored biome evidence the
# prefab bundles alone cannot provide: a bundle definition carries
# overrideBiome/priority but no world placement or collider instance.
# The streamed trees decoded here do carry placement, so _ingest_tree
# records each placed volume (classId, source, world position and
# scale, and its raw component fields) and run() aggregates them into
# extraction-report.json. Decompiled AtmosphereVolume identifies the
# fields: 1 priority, 11 overrideBiome, 14 affectsVisuals. The summary
# names them; collider geometry is still not derived here, so map
# biome remains 2D raster plus batch override.
_ATMOSPHERE_REPORT_VALUE_CAP = 512


def _report_value(value):
    if isinstance(value, bytes):
        try:
            decoded = value.decode("utf-8")
        except UnicodeDecodeError:
            return {"bytes": len(value)}
        if all(ch.isprintable() for ch in decoded):
            return decoded
        return {"bytes": len(value)}
    if isinstance(value, float) and not math.isfinite(value):
        return str(value)
    return value


def _atmosphere_summary(instances, prefabs):
    by_cid = collections.Counter()
    by_source = collections.Counter()
    fields_summary = {}
    for instance in instances:
        by_cid[instance["cid"]] += 1
        by_source[instance["src"].split("/")[0]] += 1
        for key, values in instance["fields"].items():
            entry = fields_summary.setdefault(
                key,
                dict(
                    types=collections.Counter(),
                    strings=collections.Counter(),
                    ints=collections.Counter(),
                    float_min=None,
                    float_max=None,
                    byte_lengths=collections.Counter(),
                ),
            )
            for value in values:
                if isinstance(value, str):
                    entry["types"]["string"] += 1
                    entry["strings"][value] += 1
                elif isinstance(value, dict):
                    entry["types"]["bytes"] += 1
                    entry["byte_lengths"][value["bytes"]] += 1
                elif isinstance(value, float):
                    entry["types"]["float"] += 1
                    entry["float_min"] = (
                        value
                        if entry["float_min"] is None
                        else min(entry["float_min"], value)
                    )
                    entry["float_max"] = (
                        value
                        if entry["float_max"] is None
                        else max(entry["float_max"], value)
                    )
                else:
                    entry["types"]["int"] += 1
                    entry["ints"][value] += 1

    def capped(counter):
        items = counter.most_common(_ATMOSPHERE_REPORT_VALUE_CAP)
        return dict(items), len(counter) > len(items)

    fields_out = {}
    for key in sorted(fields_summary, key=int):
        entry = fields_summary[key]
        strings, strings_truncated = capped(entry["strings"])
        ints, ints_truncated = capped(
            collections.Counter({str(k): v for k, v in entry["ints"].items()})
        )
        fields_out[key] = dict(
            types=dict(entry["types"]),
            string_values=strings,
            string_values_truncated=strings_truncated,
            int_values=ints,
            int_values_truncated=ints_truncated,
            float_min=entry["float_min"],
            float_max=entry["float_max"],
            byte_lengths={str(k): v for k, v in sorted(entry["byte_lengths"].items())},
        )
    return dict(
        named_fields={"1": "priority", "11": "overrideBiome", "14": "affectsVisuals"},
        placed=len(instances),
        by_source=dict(by_source),
        by_cid={
            cid: dict(prefab=prefabs.get(cid), placed=count)
            for cid, count in sorted(by_cid.items())
        },
        fields=fields_out,
        samples=[
            dict(
                cid=instance["cid"],
                src=instance["src"],
                position_xyz=instance["position_xyz"],
                scale=instance["scale"],
            )
            for instance in instances[:8]
        ],
    )


def _ingest_tree(b, src, origin, result):
    objects = decode_tree(b, src)
    result["stats"]["objects_decoded"] += len(objects)
    # OnBatchObjectsLoaded explicitly resets the batch root's world position.
    if src.startswith("BatchObjectsCache/"):
        batch = [int(v) for v in Path(src).stem.split("-")[-3:]]
        for obj in objects.values():
            if not obj["parent"] and obj["trs"]:
                old, q, scale = obj["trs"]
                new = [v * 160 + off for v, off in zip(batch, origin)]
                if any(abs(a - b) > 0.01 for a, b in zip(old, new)):
                    result["stats"]["batch_root_positions_corrected"] += 1
                obj["trs"] = (new, q, scale)
    cache = TransformCache(objects)
    for o in objects.values():
        atmosphere = o["components"].get("AtmosphereVolume")
        try:
            pos = cache.point(o, [0, 0, 0])
        except ValueError as e:
            result["stats"][str(e)] += 1
            if atmosphere is not None:
                result["stats"]["atmosphere_volumes_unplaced"] += 1
            continue
        if not all(math.isfinite(v) and abs(v) < 20000 for v in pos):
            result["stats"]["invalid_position"] += 1
            if atmosphere is not None:
                result["stats"]["atmosphere_volumes_unplaced"] += 1
            continue
        if atmosphere is not None:
            matrix, _offset = cache.world(o)
            result.setdefault("atmosphere", []).append(
                dict(
                    cid=o["cid"],
                    src=src,
                    position_xyz=[round(v, 3) for v in pos],
                    scale=[
                        round(
                            math.sqrt(sum(matrix[row][col] ** 2 for row in range(3))),
                            5,
                        )
                        for col in range(3)
                    ],
                    fields={
                        str(key): [_report_value(value) for value in values]
                        for key, values in sorted(atmosphere.items())
                    },
                )
            )
        if not o["parent"]:
            result["anchors"].append([src, *pos])
        if o["cid"] in _EXCLUDED_CIDS:
            result["stats"]["excluded_cid:" + o["cid"]] += 1
        elif o["cid"]:
            result["points"].append(
                [o["cid"], *[round(v, 3) for v in pos], src, o["id"]]
            )
        for i, f in enumerate(o["slots"]):
            loc = vec(one(f, 5, b""))
            xyz = cache.point(o, loc)
            result["slots"].append(
                [
                    *[round(v, 3) for v in xyz],
                    one(f, 2),
                    one(f, 3),
                    round(one(f, 4, 1), 5),
                    src,
                    f"{o['id']}:{i}",
                ]
            )
        if o["slot"]:
            f = o["slot"]
            allowed = sum(1 << v for v in f.get(2, []) if isinstance(v, int))
            result["slots"].append(
                [
                    *[round(v, 3) for v in pos],
                    one(f, 4),
                    allowed,
                    round(one(f, 7, 1), 5),
                    src,
                    o["id"],
                ]
            )


def _process_file(job):
    """Decode one cache file, collecting its error instead of raising.

    Every file is attempted so one corrupt batch cannot hide others, but
    run() refuses to publish anything when any file failed: partial
    results are diagnostic only, never a map."""
    folder, path, origin = job
    src = folder + "/" + Path(path).name
    result = dict(
        points=[],
        slots=[],
        anchors=[],
        atmosphere=[],
        stats=collections.Counter(),
        error=None,
    )
    try:
        b = Path(path).read_bytes()
        trees, cache_stats = cache_tree_bytes(folder, b)
        for key, value in cache_stats.items():
            result["stats"][key] += value
        for tree in trees:
            _ingest_tree(tree, src, origin, result)
        result["stats"][folder + "_ok"] += 1
    except Exception as e:  # noqa: BLE001 - fatal in run(), see above
        result["error"] = [
            src,
            f"{type(e).__name__}: {e}" if str(e) else type(e).__name__,
        ]
    result["stats"] = dict(result["stats"])
    return result



def merge_slots(slots, incoming, seen, stats):
    """Append slots not already seen by uid, counting duplicates."""
    for slot in incoming:
        if slot[7] in seen:
            stats["duplicate_slots"] += 1
            continue
        seen.add(slot[7])
        slots.append(slot)


def check_decode_complete(file_count, errors, placed_objects, slot_count):
    """Fail loudly instead of publishing a partial or empty map.

    Per-object unresolved positions stay counted in the report (logic-only
    authored objects legitimately have no transform), but a file that
    could not be decoded at all means whole batches of objects/slots are
    missing, and an empty result means the wrong world was read.
    """
    if not file_count:
        raise ValueError(
            "No BatchObjectsCache/CellsCache files found; refusing to "
            "publish an empty map"
        )
    if errors:
        shown = "; ".join(f"{src}: {error}" for src, error in errors[:5])
        raise ValueError(
            f"World Data decode failed for {len(errors)} of {file_count} files; "
            f"refusing to publish a partial map. First failures: {shown}"
        )
    if not placed_objects or not slot_count:
        raise ValueError(
            "World Data decode produced "
            f"{placed_objects} placed objects and {slot_count} slots; "
            "refusing to publish an empty map"
        )


def _spawn_restriction_evidence():
    """Quality-thinning evidence, when schema evidence carries it.

    Expected spawn counts that ignore SpawnRestrictionEnforcer
    overstate quality-restricted spawns; publish the recovered
    thresholds so consumers can apply them, or record unknown.
    """
    evidence = EVIDENCE / "SpawnRestrictionEnforcer.cs"
    if not evidence.is_file():
        return dict(status="unknown")
    text = evidence.read_text(encoding="utf-8-sig")
    numbers = sorted(
        {
            float(v)
            for v in re.findall(r"(?<![\w.])(0\.\d+|1\.0+)(?![\w.])", text)
        }
    )
    return dict(status="recovered", quality_thresholds=numbers)


def run():
    ensure_dir(OUT, exist_ok=True)
    enumtech = enum(EVIDENCE / "TechType.cs")
    biometypes = enum(EVIDENCE / "BiomeType.cs")
    lang = jsonc(GAME / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json")
    # prefabs.db is a BinaryWriter count followed by length-prefixed classId/path pairs.
    b = (GAME / "StreamingAssets/SNUnmanagedData/prefabs.db").read_bytes()
    count = struct.unpack_from("<i", b)[0]
    p = 4
    prefabs = {}
    for _ in range(count):
        k, p = msg(b, p)
        v, p = msg(b, p)
        prefabs[k.decode()] = v.decode()
    if not (p == len(b)):
        raise ValueError('Unexpected game data: p == len(b)')
    world = {}
    for block in (
        (BASE / "evidence/WorldEntityData.txt")
        .read_text(encoding="utf-8-sig")
        .split("WorldEntityInfo data")[1:]
    ):
        cid = re.search(r'string classId = "([^"]+)"', block)[1]
        world[cid] = dict(
            tech=int(re.search(r"techType = (\d+)", block)[1]),
            slot=int(re.search(r"slotType = (\d+)", block)[1]),
        )
    dist = jsonc(EVIDENCE / "textassets/EntityDistributions.txt")
    candidates = collections.defaultdict(list)
    distribution_diagnostics = dict(
        unknown_class_ids=[], zero_count_rows=0, zero_probability_rows=0
    )
    for cid, v in dist.items():
        if cid == "None":
            continue
        if cid not in world:
            distribution_diagnostics["unknown_class_ids"].append(cid)
            continue
        for d in v["distribution"]:
            if d["count"] <= 0:
                distribution_diagnostics["zero_count_rows"] += 1
            if d["probability"] <= 0:
                distribution_diagnostics["zero_probability_rows"] += 1
            # Count-zero entries consume roll weight and yield an
            # empty slot in CSVEntitySpawner, so they stay as
            # empty-mass competitors. Probability <= 0 entries are
            # skipped before weighting in the game, so dropping
            # those is exact.
            if d["count"] >= 0 and d["probability"] > 0:
                candidates[d["biome"]].append(
                    dict(
                        cid=cid,
                        count=d["count"],
                        weight=d["probability"],
                        slot=world[cid]["slot"],
                    )
                )
    distribution_diagnostics["unknown_class_ids"].sort()
    if distribution_diagnostics["unknown_class_ids"]:
        print(
            "WARNING distribution classIds without WorldEntityData: "
            + ", ".join(distribution_diagnostics["unknown_class_ids"])
        )
    types = []
    typeidx = {}

    def entity(cid):
        if cid not in typeidx:
            tech = world.get(cid, {}).get("tech", 0)
            key = enumtech.get(tech, "") if tech else ""
            path = prefabs.get(cid, cid)
            raw = Path(path).stem
            name = lang.get(key) if key else None
            name = name or re.sub(r"[_]+", " ", raw)
            typeidx[cid] = len(types)
            types.append(dict(id=cid, name=name, prefab=path, tech=key))
        return typeidx[cid]

    points = []
    slots = []
    errors = []
    stats = collections.Counter()
    seen = set()
    seen_slots = set()
    anchors = []
    atmosphere = []

    jobs = [
        (folder, str(path), ORIGIN)
        for folder in ["BatchObjectsCache", "CellsCache"]
        for path in sorted((BUILD / folder).glob("*.bin"))
    ]
    workers = int(os.environ.get("ATLAS_WORLD_WORKERS", "0")) or min(
        4, max(1, (os.cpu_count() or 2) // 2)
    )
    results = None
    if workers > 1 and len(jobs) > 8:
        try:
            import concurrent.futures

            with concurrent.futures.ProcessPoolExecutor(
                max_workers=workers
            ) as pool:
                # map() preserves job order, so merging below is identical
                # to the serial decode regardless of completion order.
                results = list(pool.map(_process_file, jobs, chunksize=16))
        except Exception as error:  # noqa: BLE001 - serial retry below
            print(
                f"World Data decode worker pool failed ({error}); retrying serially",
                file=sys.stderr,
            )
            results = None
    if results is None:
        results = [_process_file(job) for job in jobs]
    for result in results:
        stats.update(result["stats"])
        anchors.extend(result["anchors"])
        # The same slot can be serialized in both BatchObjectsCache
        # and CellsCache; points already dedup by uid, slots must too
        # or every expected amount for that slot doubles.
        merge_slots(slots, result["slots"], seen_slots, stats)
        atmosphere.extend(result.get("atmosphere", []))
        for cid, x, y, z, src, uid in result["points"]:
            if uid in seen:
                continue
            seen.add(uid)
            points.append([entity(cid), x, y, z, src, uid])
            stats["placed_objects"] += 1
        if result["error"]:
            errors.append(result["error"])
    try:
        check_decode_complete(len(jobs), errors, len(points), len(slots))
    except ValueError:
        # Keep the full per-file report for diagnosis, but write no map
        # outputs: the importer must see this stage fail.
        (OUT / "extraction-report.json").write_text(
            json.dumps(
                dict(
                    stats=stats,
                    files=len(jobs),
                    slots=len(slots),
                    types=len(types),
                    errors=errors,
                    root_anchor_samples=anchors[:8],
                    atmosphere_volumes=_atmosphere_summary(atmosphere, prefabs),
                ),
                indent=2,
            ),
            encoding="utf-8",
        )
        raise
    # Biome grid format verified in BiomeMapData.LoadIndexData.
    grid = (BUILD / "biomeMap.bin").read_bytes()
    w, h = grid[-2] * 64, grid[-1] * 64
    if not (len(grid) == w * h + 2):
        raise ValueError('Unexpected game data: len(grid) == w * h + 2')
    (OUT / "biomes.bin").write_bytes(grid[:-2])
    biomes = (BUILD / "biomes.csv").read_text(encoding="utf-8-sig").splitlines()[1:]
    profile = profile_for_game_root(GAME)
    index_lines = (BUILD / "index.txt").read_text(encoding="utf-8-sig").replace("\\r\\n", "\n").splitlines()
    world_dims = [int(v) for v in index_lines[2].split()]
    if len(world_dims) != 3 or any(v <= 0 for v in world_dims):
        raise ValueError(f"Unsupported terrain dimensions in index.txt: {world_dims!r}")
    data = dict(
        width=w,
        height=h,
        world_size=world_dims[0] * 32,
        world_size_x=world_dims[0] * 32,
        world_size_z=world_dims[2] * 32,
        world_dims=world_dims,
        world_folder=profile.world_folder,
        origin=ORIGIN,
        game_id=profile.id,
        # Importer-supplied layer definitions: the GUI labels and
        # classifies layers from these, never from another game's
        # names. layer_names/small_cave_names stay for older builds.
        layers=[layer.as_metadata() for layer in profile.layers],
        layer_names=[layer.name for layer in profile.layers],
        small_cave_names=list(profile.small_cave_names),
        biomes=biomes,
        types=types,
        points=points,
        slots=slots,
        slot_biomes={str(k): v for k, v in biometypes.items()},
        candidates={
            str(k): [{**v, "entity": entity(v["cid"])} for v in vals]
            for k, vals in candidates.items()
        },
        distribution_diagnostics=distribution_diagnostics,
        spawn_restriction=_spawn_restriction_evidence(),
    )
    # entity() can add candidate-only entries; list reference is shared.
    # Compact records avoid duplicating source filenames across 1M+ slots.
    sources = sorted({p[4] for p in points} | {p[6] for p in slots})
    srcidx = {v: i for i, v in enumerate(sources)}
    with (OUT / "objects.bin").open("wb") as f:
        for t, x, y, z, src, uid in points:
            f.write(struct.pack("<fffII", x, y, z, t, srcidx[src]))
    with (OUT / "slots.bin").open("wb") as f:
        for x, y, z, biome, mask, density, src, uid in slots:
            f.write(struct.pack("<fffIIfI", x, y, z, biome, mask, density, srcidx[src]))
    data.pop("points")
    data.pop("slots")
    data["sources"] = sources
    (OUT / "metadata.json").write_text(
        json.dumps(data, separators=(",", ":")), encoding="utf-8"
    )
    report = dict(
        stats=stats,
        files=len(jobs),
        excluded_cids={
            cid: dict(
                prefab=prefabs.get(cid),
                placed=stats.get("excluded_cid:" + cid, 0),
            )
            for cid in sorted(_EXCLUDED_CIDS)
        },
        slots=len(slots),
        types=len(types),
        errors=errors,
        grid=[w, h],
        root_anchor_samples=anchors[:8],
        atmosphere_volumes=_atmosphere_summary(atmosphere, prefabs),
    )
    (OUT / "extraction-report.json").write_text(
        json.dumps(report, indent=2), encoding="utf-8"
    )
    print(json.dumps(report, indent=2)[:2500])


if __name__ == "__main__":
    run()
