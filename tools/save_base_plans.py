"""Recover player-authored base layouts from the supported saved Base schema.

No meshes or textures are copied into the result. The game serializes a dense
cell grid, not one entity per room. Preserve array order and normalize occupied
subcells before translating saved faces into the planner's component slots.
This module is also embedded ahead of read_save.py, so it has no project imports.
"""

import math as _sb_math
import re as _sb_re

# Trailing-entry classification scans at most this many bytes of a packed or
# byte array, or this many unpacked entries, per array. Past the budget Atlas
# reports that it could not tell whether the ignored entries were empty
# instead of guessing. Counting the trailing total is not capped, and both
# counting and classification work in bounded chunks or in place, so a huge
# remainder is never copied or expanded.
_SB_TRAILING_SCAN_BUDGET = 16_777_216
_SB_SCAN_CHUNK = 65_536
_SB_CONTINUATION_BYTES = bytes(range(128, 256))
_SB_BENIGN_PATTERNS = {}

_SB_CELL = (5.0, 3.5, 5.0)
_SB_NORMALS = ((0, 0, 1), (0, 0, -1), (1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0))
_SB_KINDS = {
    1: ("BaseRoom", (3, 1, 3)),
    2: ("BaseFoundation", (2, 1, 2)),
    5: ("BaseObservatory", (1, 1, 1)),
    6: ("BaseConnector", (1, 1, 1)),
    7: ("BaseMoonpool", (4, 1, 3)),
    8: ("BaseMapRoom", (3, 1, 3)),
    9: ("BaseMapRoom", (3, 1, 3)),
    10: ("BaseRechargePlatform", (2, 1, 2)),
    11: ("BaseControlRoom", (3, 1, 3)),
    12: ("BaseControlRoom", (3, 1, 3)),
    13: ("BaseWallFoundation", (2, 1, 1)),
    14: ("BaseWallFoundation", (1, 1, 2)),
    15: ("BaseWallFoundation", (2, 1, 1)),
    16: ("BaseWallFoundation", (1, 1, 2)),
    17: ("BaseLargeRoom", (6, 1, 3)),
    18: ("BaseLargeRoom", (3, 1, 6)),
    19: ("BaseMoonpool", (3, 1, 4)),
}
_SB_CORRIDORS = {
    3: ("I", 0),
    12: ("I", 1),
    5: ("L", 0),
    6: ("L", 1),
    10: ("L", 2),
    9: ("L", 3),
    13: ("T", 0),
    7: ("T", 1),
    14: ("T", 2),
    11: ("T", 3),
    15: ("X", 0),
}
_SB_FACES = {
    2: "BaseWindow",
    3: "BaseHatch",
    5: "BaseLadder",
    6: "BaseReinforcement",
    7: "BaseBulkhead",
    8: "BaseBulkhead",
    10: "BaseUpgradeConsole",
    11: "BasePlanter",
    12: "BaseFiltrationMachine",
    13: "BaseWaterPark",
    14: "BaseBioReactor",
    15: "BaseNuclearReactor",
    16: "BasePartition",
    17: "BasePartitionDoor",
    18: "BaseGlassDome",
    19: "BaseLargeGlassDome",
}
_SB_WALLS = {
    "BaseRoom": [
        ((2, 0, 1), 2),
        ((2, 0, 0), 1),
        ((1, 0, 0), 1),
        ((0, 0, 0), 3),
        ((0, 0, 1), 3),
        ((0, 0, 2), 0),
        ((1, 0, 2), 0),
        ((2, 0, 2), 2),
    ],
    "BaseMoonpool": [
        ((1, 0, 0), 1),
        ((2, 0, 0), 1),
        ((1, 0, 2), 0),
        ((2, 0, 2), 0),
        ((3, 0, 1), 2),
        ((0, 0, 1), 3),
    ],
    "BaseLargeRoom": [
        ((1, 0, 0), 1),
        ((2, 0, 0), 1),
        ((3, 0, 0), 1),
        ((4, 0, 0), 1),
        ((0, 0, 1), 3),
        ((5, 0, 1), 2),
        ((1, 0, 2), 0),
        ((2, 0, 2), 0),
        ((3, 0, 2), 0),
        ((4, 0, 2), 0),
    ],
    "BaseMapRoom": [((0, 0, 1), 3), ((2, 0, 1), 2)],
    "BaseControlRoom": [((0, 0, 1), 3), ((2, 0, 1), 2)],
}


def _sb_varint(data, pos):
    result = 0
    for shift in range(0, 70, 7):
        if pos >= len(data):
            raise ValueError("Truncated saved base array")
        byte = data[pos]
        pos += 1
        result |= (byte & 127) << shift
        if byte < 128:
            return result, pos
    raise ValueError("Invalid saved base integer")


def _sb_fields(data):
    """Only Int3/Grid3Shape nested messages occur here: integers and bytes."""
    if isinstance(data, dict):
        return data
    result = {}
    pos = 0
    while pos < len(data):
        tag, pos = _sb_varint(data, pos)
        key, wire = tag >> 3, tag & 7
        if not key:
            raise ValueError("Invalid saved base field")
        if wire == 0:
            value, pos = _sb_varint(data, pos)
        elif wire == 2:
            size, pos = _sb_varint(data, pos)
            if size > len(data) - pos:
                raise ValueError("Truncated saved base message")
            value = data[pos : pos + size]
            pos += size
        else:
            raise ValueError("Unsupported saved base field type")
        result.setdefault(key, []).append(value)
    return result


def _sb_one(data, key, default=None):
    return data.get(key, [default])[-1]


def _sb_signed(value):
    value = int(value) & 0xFFFFFFFF
    return value - (1 << 32) if value & (1 << 31) else value


def _sb_int3(data):
    fields = _sb_fields(data or b"")
    return tuple(_sb_signed(_sb_one(fields, i, 0)) for i in (1, 2, 3))


def _sb_packed_count(value):
    """Count packed entries in bounded chunks without copying the array."""
    total = 0
    view = memoryview(value)
    for start in range(0, len(view), _SB_SCAN_CHUNK):
        # Every protobuf varint ends in exactly one byte below 128.
        chunk = bytes(view[start : start + _SB_SCAN_CHUNK])
        total += len(chunk.translate(None, _SB_CONTINUATION_BYTES))
    return total


def _sb_benign_pattern(benign):
    """Match a run of benign varints, including multi-byte encodings.

    A benign value below 128 is either its single byte, or that byte with the
    continuation bit set followed by zero-valued continuation bytes and a
    zero terminator, up to the ten-byte varint limit _sb_varint accepts. The
    alternatives start with disjoint byte sets, so matching is linear.
    """
    pattern = _SB_BENIGN_PATTERNS.get(benign)
    if pattern is None:
        singles = b"".join(
            _sb_re.escape(bytes([value])) for value in sorted(set(benign))
        )
        continuations = b"".join(
            _sb_re.escape(bytes([value | 128])) for value in sorted(set(benign))
        )
        pattern = _sb_re.compile(
            b"(?:[" + singles + b"]|[" + continuations + rb"]\x80{0,8}\x00)*"
        )
        _SB_BENIGN_PATTERNS[benign] = pattern
    return pattern


def _sb_ordered(values, limit, benign=(0,), label="grid"):
    """Return (prefix, total, trailing flags, has-trailing) for an array.

    Unlike technology sets, repeated grid values must retain duplicates/order,
    and every repeated occurrence counts in order. A saved grid can retain
    trailing capacity after its declared shape. The shape remains
    authoritative: decode only its prefix and count the remainder without
    expanding or copying it. The same trailing policy applies at every size:
    flags is empty when every ignored entry is benign (including multi-byte
    encodings of a benign value), contains "active" when an ignored entry is
    proven non-benign, "malformed" when ignored data is incomplete or
    invalid, and "capped" when the scan budget ran out before the ignored
    entries could be classified. Malformed data inside the declared prefix
    still raises, because that data is needed; malformed trailing data only
    sets a flag, because the declared prefix is already usable. Total counts
    complete entries, so has-trailing also covers an incomplete trailing
    entry that adds nothing to the total.
    """
    benign = tuple(benign)
    total = 0
    result = []
    flags = set()
    budget = _SB_TRAILING_SCAN_BUDGET
    has_trailing = False

    def classify_packed(value, start):
        nonlocal budget
        if "active" in flags or start >= len(value):
            return
        if budget <= 0:
            flags.add("capped")
            return
        if benign and all(0 <= item < 128 for item in benign):
            end = min(len(value), start + budget)
            stopped = _sb_benign_pattern(benign).match(value, start, end).end()
            budget -= stopped - start
            if stopped == len(value):
                return
            if stopped == end:
                flags.add("capped")
                return
            try:
                item, _ = _sb_varint(value, stopped)
            except ValueError:
                flags.add("malformed")
                return
            # A benign entry here crosses the scan budget; the pattern would
            # have matched it if it fitted inside the budget.
            flags.add("active" if item not in benign else "capped")
            return
        pos = start
        while pos < len(value):
            if budget <= 0:
                flags.add("capped")
                return
            try:
                item, pos = _sb_varint(value, pos)
            except ValueError:
                flags.add("malformed")
                return
            budget -= 1
            if item not in benign:
                flags.add("active")
                return

    for value in values:
        if isinstance(value, (bytes, bytearray, memoryview)):
            total += _sb_packed_count(value)
            pos = 0
            while pos < len(value) and len(result) < limit:
                item, pos = _sb_varint(value, pos)
                result.append(item)
            if pos < len(value):
                has_trailing = True
                classify_packed(value, pos)
        elif isinstance(value, int):
            total += 1
            if len(result) < limit:
                result.append(int(value))
            else:
                has_trailing = True
                if "active" not in flags:
                    if budget <= 0:
                        flags.add("capped")
                    else:
                        budget -= 1
                        if int(value) not in benign:
                            flags.add("active")
        else:
            raise ValueError(f"its {label} array contains an entry Atlas cannot read")
    return result, total, frozenset(flags), has_trailing


def _sb_bytes_ordered(values, limit, label):
    """Return a raw byte array's declared prefix and trailing diagnostics.

    Repeated occurrences count in order, exactly as the packed cell, face
    and glass arrays do in _sb_ordered, instead of only the last occurrence
    being read and earlier ones silently dropped. The result shape matches
    _sb_ordered: (prefix, total, trailing flags, has-trailing). Only the
    declared prefix is copied; the discarded remainder is scanned in bounded
    chunks in place, never copied whole.
    """
    prefix = bytearray()
    total = 0
    flags = set()
    budget = _SB_TRAILING_SCAN_BUDGET
    has_trailing = False
    for value in values:
        if not isinstance(value, (bytes, bytearray, memoryview)):
            raise ValueError(f"its {label} array is not in the expected byte format")
        view = memoryview(value)
        total += len(view)
        take = min(limit - len(prefix), len(view))
        if take:
            prefix.extend(view[:take])
        if take < len(view):
            has_trailing = True
            if "active" not in flags:
                pos = take
                while pos < len(view) and budget > 0:
                    end = min(len(view), pos + _SB_SCAN_CHUNK, pos + budget)
                    if bytes(view[pos:end]).translate(None, b"\x00"):
                        flags.add("active")
                        break
                    budget -= end - pos
                    pos = end
                if pos < len(view) and "active" not in flags:
                    flags.add("capped")
    return bytes(prefix), total, frozenset(flags), has_trailing


def _sb_rotate(p, yaw):
    x, y, z = p
    return ((x, y, z), (z, y, -x), (-x, y, -z), (-z, y, x))[yaw % 4]


def _sb_world_origin(obj, objects):
    point = (0.0, 0.0, 0.0)
    seen = set()
    while obj:
        if obj["id"] in seen or len(seen) > 256:
            return None
        seen.add(obj["id"])
        trs = obj.get("local")
        if not trs:
            return None
        vx, vy, vz = [a * b for a, b in zip(point, trs["scale"])]
        x, y, z, w = trs["rotation"]
        tx, ty, tz = 2 * (y * vz - z * vy), 2 * (z * vx - x * vz), 2 * (x * vy - y * vx)
        point = [
            vx + w * tx + y * tz - z * ty,
            vy + w * ty + z * tx - x * tz,
            vz + w * tz + x * ty - y * tx,
        ]
        point = [a + b for a, b in zip(point, trs["position"])]
        if not all(_sb_math.isfinite(v) and abs(v) < 1e6 for v in point):
            return None
        parent = obj.get("parent")
        if not parent:
            return point
        obj = objects.get(parent)
        if obj is None:
            return None
    return None


def _sb_quat(values):
    if not isinstance(values, (list, tuple)) or len(values) != 4:
        return None
    if not all(isinstance(v, (int, float)) and _sb_math.isfinite(v) for v in values):
        return None
    length = _sb_math.sqrt(sum(float(v) * float(v) for v in values))
    if length <= 1e-12:
        return None
    return [float(v) / length for v in values]


def _sb_quat_multiply(a, b):
    ax, ay, az, aw = a
    bx, by, bz, bw = b
    return _sb_quat(
        [
            aw * bx + ax * bw + ay * bz - az * by,
            aw * by - ax * bz + ay * bw + az * bx,
            aw * bz + ax * by - ay * bx + az * bw,
            aw * bw - ax * bx - ay * by - az * bz,
        ]
    )


def _sb_chain(obj, objects):
    chain = []
    seen = set()
    while obj is not None:
        uid = obj.get("id")
        if not uid or uid in seen or len(chain) >= 256:
            return None
        seen.add(uid)
        chain.append(obj)
        parent = obj.get("parent")
        if not parent:
            return chain
        obj = objects.get(parent)
        if obj is None:
            return None
    return None


def _sb_world_transform(obj, objects):
    chain = _sb_chain(obj, objects)
    if chain is None:
        return None
    rotation = [0.0, 0.0, 0.0, 1.0]
    scale = [1.0, 1.0, 1.0]
    for node in reversed(chain):
        trs = node.get("local")
        if not trs:
            return None
        q = _sb_quat(trs.get("rotation"))
        if q is None:
            return None
        if not all(
            isinstance(v, (int, float)) and _sb_math.isfinite(v)
            for v in trs.get("position", [])
        ) or len(trs.get("position", [])) != 3:
            return None
        if not all(
            isinstance(v, (int, float)) and _sb_math.isfinite(v)
            for v in trs.get("scale", [])
        ) or len(trs.get("scale", [])) != 3:
            return None
        rotation = _sb_quat_multiply(rotation, q)
        if rotation is None:
            return None
        scale = [a * float(b) for a, b in zip(scale, trs["scale"])]
    origin = _sb_world_origin(obj, objects)
    if origin is None:
        return None
    return {"position": origin, "rotation": rotation, "scale": scale}


def _sb_relative_transform(candidate, base, objects):
    """Candidate transform in Base-local (plan) coordinates.

    Plan placements are (cell + cellOffset) * cellSize, which is exactly
    Base.GridToLocal(cell): plan metres are Base-local metres. Composing
    the candidate's local TRS chain up to (but excluding) the Base node
    therefore gives its position/rotation in plan axes directly, with no
    world-space detour and no assumption about the base's world heading.
    """
    chain = []
    seen = set()
    node = candidate
    while node is not None and node.get("id") != base.get("id"):
        uid = node.get("id")
        if not uid or uid in seen or len(chain) >= 256:
            return None
        seen.add(uid)
        chain.append(node)
        parent = node.get("parent")
        if not parent:
            return None
        node = objects.get(parent)
        if node is None:
            return None
    if node is None:
        return None
    rotation = [0.0, 0.0, 0.0, 1.0]
    for item in reversed(chain):
        trs = item.get("local")
        if not trs:
            return None
        q = _sb_quat(trs.get("rotation"))
        if q is None:
            return None
        rotation = _sb_quat_multiply(rotation, q)
        if rotation is None:
            return None
    point = [0.0, 0.0, 0.0]
    for item in chain:
        trs = item["local"]
        q = _sb_quat(trs.get("rotation"))
        if q is None or len(trs.get("position", [])) != 3 or len(trs.get("scale", [])) != 3:
            return None
        if not all(
            isinstance(v, (int, float)) and _sb_math.isfinite(v)
            for v in list(trs["position"]) + list(trs["scale"])
        ):
            return None
        vx, vy, vz = [a * float(b) for a, b in zip(point, trs["scale"])]
        x, y, z, w = q
        tx, ty, tz = 2 * (y * vz - z * vy), 2 * (z * vx - x * vz), 2 * (x * vy - y * vx)
        point = [
            vx + w * tx + y * tz - z * ty + float(trs["position"][0]),
            vy + w * ty + z * tx - x * tz + float(trs["position"][1]),
            vz + w * tz + x * ty - y * tx + float(trs["position"][2]),
        ]
        if not all(_sb_math.isfinite(v) and abs(v) < 1e6 for v in point):
            return None
    return {"position": point, "rotation": rotation}


def _sb_wall_slot(tech, local, direction):
    if tech in _SB_WALLS:
        try:
            return _SB_WALLS[tech].index((tuple(local), direction))
        except ValueError:
            return None
    if tech.startswith("BaseCorridor"):
        suffix = tech[-1]
        # Caps first (existing slot indices), then authored solid
        # side/top/bottom faces in extractor order East, West,
        # Above, Below. L and glass L have no side faces; glass I
        # has only the bottom hatch.
        if "Glass" in tech:
            directions = {"I": [0, 1, 5], "L": [0, 2]}.get(suffix, [])
        else:
            directions = {
                "I": [0, 1, 2, 3, 4, 5],
                "L": [0, 2],
                "T": [0, 2, 3, 1, 4, 5],
                "X": [0, 2, 1, 3, 4, 5],
            }.get(suffix, [])
        try:
            return directions.index(direction)
        except ValueError:
            return None
    return None


def _sb_ladder_slot(tech, local):
    if tech.startswith("BaseCorridor"):
        return 0 if tuple(local) == (0, 0, 0) else None
    width = 3 if tech == "BaseRoom" else 6 if tech == "BaseLargeRoom" else 0
    positions = (
        [(x, 0, z) for x in range(width) for z in range(3) if (x == 1 or z == 1)]
        if width == 3
        else [(x, 0, z) for x in range(width) for z in range(3) if 0 < x < 5 or z == 1]
    )
    try:
        return positions.index(tuple(local))
    except ValueError:
        return None


def extract_base_plans(objects, labels):
    """Return one independently editable local-grid design per saved player base.

    Bases retain their own local building orientation; their original world origin
    is metadata, not an offset that makes the imported plan hard to navigate.
    Unknown versions, cells, face placements and free furniture are reported.
    """
    if not isinstance(objects, dict):
        objects = {o["id"]: o for o in objects if o.get("id")}
    result = []
    for obj in sorted(objects.values(), key=lambda o: o.get("id", "")):
        payload = obj.get("components", {}).get("Base")
        if payload is None:
            continue
        warnings = []
        unsupported = 0
        try:
            shape = _sb_fields(_sb_one(payload, 1, b""))
            size = tuple(int(_sb_one(shape, i, 0)) for i in (1, 2, 3))
            n = size[0] * size[1] * size[2]
            dimensions = "x".join(str(v) for v in size)
            if any(v <= 0 or v > 4096 for v in size):
                raise ValueError(
                    f"its declared grid dimensions are {dimensions}, "
                    "which Atlas cannot read safely"
                )
            if int(_sb_one(shape, 4, size[0] * size[1])) != size[0] * size[1]:
                raise ValueError(
                    f"its declared {dimensions} grid has an inconsistent row stride"
                )
            if n > 500000:
                raise ValueError(
                    f"its declared {dimensions} grid contains {n:,} cells, "
                    "above Atlas's 500,000-cell safety limit"
                )

            def require_entries(label, total, expected):
                if total < expected:
                    raise ValueError(
                        f"its {label} array has {total:,} entries for a "
                        f"{dimensions} grid ({expected:,} expected)"
                    )

            def note_trailing(label, total, expected, flags, has_trailing):
                nonlocal unsupported
                if not has_trailing:
                    return
                if not flags:
                    # Empty trailing capacity is normal game
                    # serialization: Base arrays only ever grow
                    # (EnsureArraySize), so a shrunk grid keeps its
                    # old capacity in the save. Nothing was lost.
                    return
                if total > expected:
                    warning = (
                        f"The saved base {label} array contained {total:,} entries "
                        f"for a {dimensions} grid ({expected:,} expected). Atlas "
                        f"used the first {expected:,} and ignored "
                        f"{total - expected:,} trailing entries."
                    )
                else:
                    warning = (
                        f"The saved base {label} array contained extra data "
                        f"after the {expected:,} entries expected for a "
                        f"{dimensions} grid. Atlas used the first "
                        f"{expected:,} entries and ignored the extra data."
                    )
                if flags:
                    unsupported += 1
                if "active" in flags:
                    warning += (
                        " Some ignored entries were not empty, so check the "
                        "imported layout carefully."
                    )
                else:
                    reasons = []
                    if "malformed" in flags:
                        reasons.append("some of that data was incomplete or invalid")
                    if "capped" in flags:
                        reasons.append("there was too much of it to check")
                    if reasons:
                        warning += (
                            " Atlas could not tell whether the ignored "
                            "entries were empty because "
                            + " and ".join(reasons)
                            + ", so check the imported layout carefully."
                        )
                warnings.append(warning)

            cells, cells_total, cells_flags, cells_trailing = _sb_ordered(
                payload.get(3, []), n, label="cell"
            )
            faces, faces_total, faces_flags, faces_trailing = _sb_ordered(
                payload.get(2, []), n * 6, benign=(0, 1, 9), label="face"
            )
            glass, glass_total, glass_flags, glass_trailing = _sb_ordered(
                payload.get(7, []), n, label="glass"
            )
            links, links_total, links_flags, links_trailing = _sb_bytes_ordered(
                payload.get(4, []), n, "link"
            )
            masks, masks_total, masks_flags, masks_trailing = _sb_bytes_ordered(
                payload.get(6, []), n, "mask"
            )
            offset = _sb_int3(_sb_one(payload, 5, b""))
            require_entries("cell", cells_total, n)
            require_entries("face", faces_total, n * 6)
            require_entries("link", links_total, n)
            if masks_total:
                require_entries("mask", masks_total, n)
            if glass_total:
                require_entries("glass", glass_total, n)
            note_trailing("cell", cells_total, n, cells_flags, cells_trailing)
            note_trailing("face", faces_total, n * 6, faces_flags, faces_trailing)
            note_trailing("link", links_total, n, links_flags, links_trailing)
            note_trailing("mask", masks_total, n, masks_flags, masks_trailing)
            note_trailing("glass", glass_total, n, glass_flags, glass_trailing)
            point = lambda i: (
                i % size[0],
                (i // size[0]) % size[1],
                i // (size[0] * size[1]),
            )
            index = lambda p: (
                p[0] + p[1] * size[0] + p[2] * size[0] * size[1]
                if all(0 <= p[i] < size[i] for i in range(3))
                else -1
            )

            def owner(i):
                p = point(i)
                if cells[i] == 3:
                    link = links[i]
                    p = tuple(
                        a - b
                        for a, b in zip(p, ((link >> 5) & 7, (link >> 3) & 3, link & 7))
                    )
                return index(p)

            def valid_observatory_neighbor(cell, direction):
                adjacent = tuple(a + b for a, b in zip(cell, _SB_NORMALS[direction]))
                j = index(adjacent)
                if j < 0:
                    return False
                normalized = owner(j)
                if normalized < 0:
                    return False
                other = cells[normalized]
                opposite = (1, 0, 3, 2, 5, 4)[direction]
                if other == 4:
                    return bool(links[normalized] & (1 << opposite))
                if other not in (1, 7, 17, 18, 19):
                    return False
                target, unused = _SB_KINDS[other]
                rotation = 3 if other in (18, 19) else 0
                adjustment = (2, 0, 0) if rotation else (0, 0, 0)
                relative = _sb_rotate(
                    tuple(
                        adjacent[a] - point(normalized)[a] - adjustment[a]
                        for a in range(3)
                    ),
                    (-rotation) % 4,
                )
                normal = _sb_rotate(_SB_NORMALS[opposite], (-rotation) % 4)
                slot = _sb_wall_slot(target, relative, _SB_NORMALS.index(normal))
                return slot is not None and (other != 1 or slot % 2 == 0)

            placed = []
            by_index = {}
            next_id = 1
            for i, kind in enumerate(cells):
                if kind in (0, 3):
                    continue
                if masks and not masks[i] & 64:
                    continue
                cell = point(i)
                yaw = 0
                shift = (0, 0, 0)
                if kind == 4:
                    definition = _SB_CORRIDORS.get(links[i])
                    if definition is None:
                        unsupported += 1
                        warnings.append(
                            "A corridor has an unsupported connection pattern."
                        )
                        continue
                    suffix, yaw = definition
                    if glass and glass[i] and suffix not in ("I", "L"):
                        unsupported += 1
                        warnings.append("A glass corridor shape is not supported.")
                        continue
                    tech = (
                        "BaseCorridor"
                        + ("Glass" if glass and glass[i] else "")
                        + suffix
                    )
                    dims = (1, 1, 1)
                elif kind in _SB_KINDS:
                    tech, dims = _SB_KINDS[kind]
                    if kind in (9, 12):
                        yaw = 1
                        shift = (0, 0, 2)
                    elif kind in (13, 14, 15, 16):
                        # WallFoundationN/W/S/E: one catalogue piece
                        # rotated to each saved orientation. The
                        # canonical mesh facing is unproven without a
                        # Below Zero save to check against.
                        yaw, shift = {
                            13: (0, (0, 0, 0)),
                            14: (3, (0, 0, 0)),
                            15: (2, (1, 0, 0)),
                            16: (1, (0, 0, 1)),
                        }[kind]
                    elif kind in (18, 19):
                        yaw = 3
                        shift = (2, 0, 0)
                    elif kind == 5:
                        # Observatory entrance priority: South, West, North, East.
                        for direction, angle in ((1, 1), (3, 2), (0, 3), (2, 0)):
                            if valid_observatory_neighbor(cell, direction):
                                yaw = angle
                                break
                else:
                    unsupported += 1
                    warnings.append("A saved base cell type is not supported.")
                    continue
                placement = dict(
                    id=next_id,
                    base_id=1,
                    tech=tech,
                    position=[
                        (cell[a] + offset[a] + shift[a]) * _SB_CELL[a] for a in range(3)
                    ],
                    yaw=yaw,
                    charging=True,
                    temperature=25.0,
                )
                by_index[i] = (placement, cell, shift)
                placed.append(placement)
                next_id += 1
            attachments = []
            seen = set()
            physical = set()
            # A large-room alien containment spans two neighbouring centre
            # cells, and the save marks both cells. Collect its centre
            # slots first so one tank is not imported per marked cell.
            containment_slots = {}
            for i in range(n):
                normalized = owner(i)
                if normalized not in by_index:
                    continue
                placement, origin, shift = by_index[normalized]
                tech = placement["tech"]
                yaw = placement["yaw"]
                raw = point(i)
                local = _sb_rotate(
                    tuple(raw[a] - origin[a] - shift[a] for a in range(3)), (-yaw) % 4
                )
                for direction in range(6):
                    face = faces[i * 6 + direction]
                    if face in (0, 1, 9) or face >= 128:
                        continue
                    if masks and not masks[i] & (1 << direction):
                        continue
                    if face == 20:
                        # ControlRoomModule is integral Control Room
                        # geometry in the planner, not an attachment.
                        continue
                    component = _SB_FACES.get(face)
                    if component is None:
                        unsupported += 1
                        warnings.append(
                            "An unsupported saved face was omitted."
                        )
                        continue
                    normal = _sb_rotate(_SB_NORMALS[direction], (-yaw) % 4)
                    local_direction = _SB_NORMALS.index(normal)
                    slot = None
                    if face in (18, 19):
                        slot = 0
                    elif face in (13, 14, 15):
                        if tech == "BaseRoom" and local == (1, 0, 1):
                            slot = 0
                        elif (
                            tech == "BaseLargeRoom"
                            and local[2] == 1
                            and 1 <= local[0] <= 4
                        ):
                            slot = local[0] - 1
                    elif face in (16, 17):
                        # Planner partition slot: grid_cells index
                        # (x-major over the 6x1x3 large room) * 4 +
                        # direction (North, South, East, West).
                        if tech == "BaseLargeRoom" and local_direction < 4:
                            slot = (local[0] * 3 + local[2]) * 4 + local_direction
                    elif face == 5:
                        slot = _sb_ladder_slot(tech, local)
                    else:
                        slot = _sb_wall_slot(tech, local, local_direction)
                    if slot is None:
                        unsupported += 1
                        warnings.append(
                            "A component uses a position the base planner cannot yet represent."
                        )
                        continue
                    if face == 13 and tech == "BaseLargeRoom":
                        containment_slots.setdefault(placement["id"], set()).add(slot)
                        continue
                    key = (placement["id"], component, slot)
                    if key in seen:
                        continue
                    if face in (5, 7, 8):
                        # Adjacent opposite saved faces describe one physical fitting.
                        other = tuple(
                            raw[a] + _SB_NORMALS[direction][a] for a in range(3)
                        )
                        plane = (component, tuple(sorted((raw, other))))
                        if plane in physical:
                            continue
                        physical.add(plane)
                    seen.add(key)
                    attachments.append(
                        dict(
                            id=next_id,
                            parent_id=placement["id"],
                            tech=component,
                            wall_slot=slot,
                            charging=True,
                            temperature=25.0,
                        )
                    )
                    next_id += 1
            for parent_id in sorted(containment_slots):
                slots = sorted(containment_slots[parent_id])
                covered_until = -1
                for slot in slots:
                    if slot < covered_until:
                        continue
                    if slot + 1 not in slots:
                        unsupported += 1
                        warnings.append(
                            "A large-room alien containment did not span two "
                            "saved centre cells, so check its imported position."
                        )
                    attachments.append(
                        dict(
                            id=next_id,
                            parent_id=parent_id,
                            tech="BaseWaterPark",
                            wall_slot=slot,
                            charging=True,
                            temperature=25.0,
                        )
                    )
                    next_id += 1
                    covered_until = slot + 2
            # Independent Constructable descendants are arbitrary
            # placements. Face/grid modules are spawned by Base from the
            # face arrays and carry no UniqueIdentifier, so they do not
            # appear as saved objects; a saved Constructable descendant
            # is therefore not a duplicate of a grid/face attachment.
            # ConstructableBase (the structural wrapper) is excluded.
            free_placements = []
            free_keys = set()
            constructable_components = {
                "Constructable",
                "BasePowerDistributor",
                "BaseSpotLight",
                "BasePipeConnector",
            }
            for candidate in sorted(objects.values(), key=lambda o: o.get("id", "")):
                if candidate is obj:
                    continue
                if not (
                    candidate.get("components", {}).keys()
                    & constructable_components
                ):
                    continue
                relative = _sb_relative_transform(candidate, obj, objects)
                if relative is None:
                    # Only warn when it actually belongs to this base.
                    chain = _sb_chain(candidate, objects) or []
                    if any(node.get("id") == obj["id"] for node in chain):
                        unsupported += 1
                        warnings.append(
                            "A free-standing component could not be placed "
                            "because its saved transform was unresolved."
                        )
                    continue
                meta = labels.get(candidate.get("class_id"), {}) if labels else {}
                tech = meta.get("tech") or ""
                if not tech:
                    unsupported += 1
                    warnings.append(
                        "A free-standing component could not be identified "
                        "from imported data and was omitted."
                    )
                    continue
                key = (
                    tech,
                    tuple(round(v, 3) for v in relative["position"]),
                    tuple(round(v, 4) for v in relative["rotation"]),
                )
                if key in free_keys:
                    continue
                free_keys.add(key)
                free_placements.append(
                    dict(
                        id=next_id,
                        base_id=1,
                        tech=tech,
                        position=relative["position"],
                        rotation=relative["rotation"],
                        charging=True,
                        temperature=25.0,
                    )
                )
                next_id += 1
            world_transform = _sb_world_transform(obj, objects)
            world = world_transform["position"] if world_transform else None
            plan = dict(
                placements=placed,
                attachments=attachments,
                free_placements=free_placements,
                disabled_partitions=[],
                depth=max(0.0, -world[1]) if world else 0.0,
                daylight=1.0,
                selected=None,
                selected_ids=[],
                base_names={"1": "Imported base"},
                gathered=[],
            )
            if world is None:
                warnings.append(
                    "Original world position was unavailable; set the depth after importing."
                )
            result.append(
                dict(
                    id=obj["id"],
                    name="Base " + str(len(result) + 1),
                    plan=plan,
                    world_origin=world,
                    world_rotation=world_transform["rotation"] if world_transform else None,
                    world_scale=world_transform["scale"] if world_transform else None,
                    warnings=list(dict.fromkeys(warnings)),
                    unsupported_count=unsupported,
                )
            )
        except (ValueError, TypeError, IndexError, KeyError, OverflowError) as error:
            detail = str(error).rstrip(".")
            result.append(
                dict(
                    id=obj["id"],
                    name="Base " + str(len(result) + 1),
                    plan=None,
                    world_origin=None,
                    world_rotation=None,
                    world_scale=None,
                    warnings=[
                        "Atlas could not read this saved base: "
                        f"{detail}. It cannot be added to the planner, and "
                        "your save was not changed."
                    ],
                    unsupported_count=1,
                )
            )
    return result
