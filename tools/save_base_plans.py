"""Recover player-authored base layouts from the supported saved Base schema.

No meshes or textures are copied into the result. The game serializes a dense
cell grid, not one entity per room. Preserve array order and normalize occupied
subcells before translating saved faces into the planner's component slots.
This module is also embedded ahead of read_save.py, so it has no project imports.
"""

import math as _sb_math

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


def _sb_ordered_count(values):
    """Count packed/unpacked entries without expanding a hostile array."""
    total = 0
    for value in values:
        if isinstance(value, (bytes, bytearray)):
            # Every protobuf varint ends in exactly one byte below 128.
            total += len(bytes(value).translate(None, bytes(range(128, 256))))
        else:
            total += 1
    return total


def _sb_ordered(values, limit, benign=(0,)):
    """Return the declared prefix, total count and discarded-active flag.

    Unlike technology sets, repeated grid values must retain duplicates/order.
    A saved grid can retain trailing capacity after its declared shape. The
    shape remains authoritative: decode only its prefix, count the remainder
    without expanding it, and report whether discarded entries were active.
    """
    total = _sb_ordered_count(values)
    result = []
    discarded_packed = []
    discarded_unpacked = []
    for value in values:
        if isinstance(value, (bytes, bytearray)):
            pos = 0
            while pos < len(value) and len(result) < limit:
                item, pos = _sb_varint(value, pos)
                result.append(item)
            if pos < len(value):
                discarded_packed.append(bytes(value[pos:]))
        elif len(result) < limit:
            result.append(int(value))
        else:
            discarded_unpacked.append(int(value))

    discarded_active = any(item not in benign for item in discarded_unpacked)
    if total - limit <= 1_000_000:
        for packed in discarded_packed:
            pos = 0
            while pos < len(packed):
                item, pos = _sb_varint(packed, pos)
                discarded_active = discarded_active or item not in benign
    else:
        # Do not decode an enormous remainder merely to classify a warning.
        # Single-byte benign values can be removed in C; anything left,
        # including a multi-byte encoding, is conservatively active.
        benign_bytes = bytes(value for value in benign if 0 <= value < 128)
        discarded_active = discarded_active or any(
            packed.translate(None, benign_bytes) for packed in discarded_packed
        )
    return result, total, discarded_active


def _sb_bytes_prefix(value, limit):
    """Return a raw byte array's declared prefix and trailing diagnostics."""
    value = bytes(value or b"")
    discarded = value[limit:]
    return value[:limit], len(value), bool(discarded.strip(b"\x00"))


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


def _sb_wall_slot(tech, local, direction):
    if tech in _SB_WALLS:
        try:
            return _SB_WALLS[tech].index((tuple(local), direction))
        except ValueError:
            return None
    if tech.startswith("BaseCorridor"):
        suffix = tech[-1]
        directions = {"I": [0, 1], "L": [0, 2], "T": [0, 2, 3], "X": [0, 2, 1, 3]}.get(
            suffix, []
        )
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

            def note_trailing(label, total, expected, active):
                nonlocal unsupported
                if total <= expected:
                    return
                warning = (
                    f"The saved base {label} array contained {total:,} entries "
                    f"for a {dimensions} grid ({expected:,} expected). Atlas "
                    f"used the first {expected:,} and ignored "
                    f"{total - expected:,} trailing entries."
                )
                if active:
                    unsupported += 1
                    warning += (
                        " Some ignored entries were not empty, so check the "
                        "imported layout carefully."
                    )
                warnings.append(warning)

            cells, cells_total, cells_active = _sb_ordered(payload.get(3, []), n)
            faces, faces_total, faces_active = _sb_ordered(
                payload.get(2, []), n * 6, benign=(0, 1, 9)
            )
            glass, glass_total, glass_active = _sb_ordered(payload.get(7, []), n)
            links, links_total, links_active = _sb_bytes_prefix(
                _sb_one(payload, 4, b""), n
            )
            masks, masks_total, masks_active = _sb_bytes_prefix(
                _sb_one(payload, 6, b""), n
            )
            offset = _sb_int3(_sb_one(payload, 5, b""))
            require_entries("cell", cells_total, n)
            require_entries("face", faces_total, n * 6)
            require_entries("link", links_total, n)
            if masks_total:
                require_entries("mask", masks_total, n)
            if glass_total:
                require_entries("glass", glass_total, n)
            note_trailing("cell", cells_total, n, cells_active)
            note_trailing("face", faces_total, n * 6, faces_active)
            note_trailing("link", links_total, n, links_active)
            note_trailing("mask", masks_total, n, masks_active)
            note_trailing("glass", glass_total, n, glass_active)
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
                    if kind == 9:
                        yaw = 1
                        shift = (0, 0, 2)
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
                    component = _SB_FACES.get(face)
                    if component is None:
                        unsupported += 1
                        warnings.append(
                            "Partitions or an unsupported saved face were omitted."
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
            # Free constructables are retained only when the current planner can
            # represent their exact mounting. Omit rather than stack them at a
            # fabricated default position; show the omission count in the preview.
            for candidate in objects.values():
                if candidate is obj or "Constructable" not in candidate.get(
                    "components", {}
                ):
                    continue
                current = candidate.get("parent")
                visited = set()
                belongs = False
                while (
                    current
                    and current in objects
                    and current not in visited
                    and len(visited) < 256
                ):
                    if current == obj["id"]:
                        belongs = True
                        break
                    visited.add(current)
                    current = objects[current].get("parent")
                if belongs:
                    unsupported += 1
                    warnings.append(
                        "Free-standing or freely mounted furniture is not reconstructed by the current planner."
                    )
            world = _sb_world_origin(obj, objects)
            rotation = (obj.get("local") or {}).get("rotation", [0.0, 0.0, 0.0, 1.0])
            if any(abs(rotation[i]) > 1e-4 for i in (0, 1, 2)):
                warnings.append(
                    "The base is aligned to its own building grid; its world heading is not retained."
                )
            plan = dict(
                placements=placed,
                attachments=attachments,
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
                    warnings=[
                        "Atlas could not read this saved base: "
                        f"{detail}. It cannot be added to the planner, and "
                        "your save was not changed."
                    ],
                    unsupported_count=1,
                )
            )
    return result
