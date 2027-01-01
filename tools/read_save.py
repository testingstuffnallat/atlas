"""Read a Subnautica save without modifying or executing any of its content."""

import argparse
import hashlib
import json
import math
import re
import struct
import zipfile
import zlib
from pathlib import Path

# A slot should be far smaller; this is a hard ceiling for accidental or hostile inputs.
LIMIT = 64 * 1024 * 1024



# EntitySlot.Type ordinals; EntitySlotData flags are 1 << ordinal.
SLOT_TYPE_NAMES = ("Small", "Medium", "Large", "Tall", "Creature")

def varint(data, pos):
    """Read one protobuf base-128 integer and return (value, next_offset)."""
    value = 0
    for shift in range(0, 70, 7):
        if pos >= len(data):
            raise ValueError("Truncated save data")
        byte = data[pos]
        pos += 1
        value |= (byte & 127) << shift
        if byte < 128:
            return value, pos
    raise ValueError("Invalid save varint")


def message(data, pos):
    """Read one protobuf length-delimited record, enforcing the input ceiling."""
    length, pos = varint(data, pos)
    end = pos + length
    if length > LIMIT or end > len(data):
        raise ValueError("Truncated or oversized save record")
    return data[pos:end], end


def fields(data, allow_nonfinite=False):
    """Decode one protobuf message into field-number -> repeated values.

    Length-delimited values remain bytes. Callers decode them only when the known
    schema says they contain a nested message or UTF-8 string. Component
    payloads may legitimately contain non-finite timers, so callers decoding
    those payloads opt in explicitly; structural messages stay strict.
    """
    result = {}
    pos = 0
    count = 0
    while pos < len(data):
        tag, pos = varint(data, pos)
        key, wire = tag >> 3, tag & 7
        if not key:
            raise ValueError("Invalid save field")
        if wire == 0:
            value, pos = varint(data, pos)
        elif wire == 2:
            value, pos = message(data, pos)
        elif wire in (1, 5):
            width = 8 if wire == 1 else 4
            if pos + width > len(data):
                raise ValueError("Truncated numeric field")
            value = struct.unpack_from("<d" if width == 8 else "<f", data, pos)[0]
            if not allow_nonfinite and not math.isfinite(value):
                raise ValueError("Non-finite save value")
            pos += width
        else:
            raise ValueError("Unsupported save wire type")
        result.setdefault(key, []).append(value)
        count += 1
        if count > 100000:
            raise ValueError("Too many save fields")
    return result


def one(data, key, default=None):
    return data.get(key, [default])[-1]


def text(data, key):
    return one(data, key, b"").decode("utf-8")


def numbers(values):
    result = []
    for value in values:
        if isinstance(value, bytes):
            pos = 0
            while pos < len(value):
                number, pos = varint(value, pos)
                result.append(number)
        elif not isinstance(value, float) or math.isfinite(value):
            result.append(value)
    return sorted(set(result))


def finite_value(value, default=None):
    """Return an extracted number only when it can safely enter the snapshot."""
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)) and math.isfinite(value):
        return value
    return default


def vector(data, size=3, default=None):
    # Transform vectors are validated by transform_point, which leaves a
    # non-finite position unresolved instead of discarding the whole record.
    values = fields(data, allow_nonfinite=True) if data else {}
    fallback = default or [0.0] * size
    return [one(values, i + 1, fallback[i]) for i in range(size)]


def _finite_vector(values, size):
    return (
        isinstance(values, (list, tuple))
        and len(values) == size
        and all(isinstance(v, (int, float)) and math.isfinite(v) for v in values)
    )


def _quat_normalize(q):
    if not _finite_vector(q, 4):
        return None
    length = math.sqrt(sum(float(v) * float(v) for v in q))
    if not math.isfinite(length) or length <= 1e-12:
        return None
    return [float(v) / length for v in q]


def _quat_multiply(a, b):
    """Hamilton product a*b: apply b first, then a (Unity parent*child)."""
    ax, ay, az, aw = a
    bx, by, bz, bw = b
    return _quat_normalize(
        [
            aw * bx + ax * bw + ay * bz - az * by,
            aw * by - ax * bz + ay * bw + az * bx,
            aw * bz + ax * by - ay * bx + az * bw,
            aw * bw - ax * bx - ay * by - az * bz,
        ]
    )


def _quat_rotate(q, point):
    x, y, z, w = q
    vx, vy, vz = point
    tx, ty, tz = 2 * (y * vz - z * vy), 2 * (z * vx - x * vz), 2 * (x * vy - y * vx)
    return [
        vx + w * tx + y * tz - z * ty,
        vy + w * ty + z * tx - x * tz,
        vz + w * tz + x * ty - y * tx,
    ]


def _ancestor_chain(obj, objects):
    """[obj, parent, ..., root], or None for cycle/missing/too deep."""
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


def _ancestor_ids(obj, objects):
    """Strict ancestor object ids, nearest first; [] if unresolved.

    Nested items are not always direct children of their host
    item: a battery sits under a tool's battery-slot node, a
    loaded propulsion item under its storage root, a scanner
    module under the functionality node. The full chain lets
    the UI find the nearest host item/structure without
    assuming direct parentage.
    """
    chain = _ancestor_chain(obj, objects)
    if not chain:
        return []
    return [node["id"] for node in chain[1:]]


def world_transform(obj, objects):
    """Composed world position/rotation/scale, or None if unresolved.

    Scale is the component-wise product of ancestor scales. That is the
    exact composed scale only when ancestor rotations do not shear the
    axes; Unity itself exposes the same approximation as lossyScale.
    """
    chain = _ancestor_chain(obj, objects)
    if chain is None:
        return None
    position = [0.0, 0.0, 0.0]
    rotation = [0.0, 0.0, 0.0, 1.0]
    scale = [1.0, 1.0, 1.0]
    # Compose root-first so each local TRS is applied inside its parent.
    # Position is accumulated by applying the chain to the origin below;
    # rotation/scale accumulate parent*child.
    for node in reversed(chain):
        trs = node.get("local")
        if not trs:
            return None
        local_q = _quat_normalize(trs.get("rotation"))
        if (
            local_q is None
            or not _finite_vector(trs.get("position"), 3)
            or not _finite_vector(trs.get("scale"), 3)
        ):
            return None
        rotation = _quat_multiply(rotation, local_q)
        if rotation is None:
            return None
        scale = [a * float(b) for a, b in zip(scale, trs["scale"])]
        if not _finite_vector(scale, 3):
            return None
    point = [0.0, 0.0, 0.0]
    for node in chain:
        trs = node["local"]
        local_q = _quat_normalize(trs["rotation"])
        scaled = [a * float(b) for a, b in zip(point, trs["scale"])]
        rotated = _quat_rotate(local_q, scaled)
        point = [a + float(b) for a, b in zip(rotated, trs["position"])]
        if not all(math.isfinite(v) and abs(v) < 1_000_000 for v in point):
            return None
    position = point
    return {"position": position, "rotation": rotation, "scale": scale}


def transform_point(obj, point, objects):
    """Apply every local TRS in order, including ancestor rotations/scales.

    An unresolved parent is not a world root. Returning None prevents plotting
    local coordinates as apparently valid world coordinates.
    """
    if not _finite_vector(point, 3):
        return None
    chain = _ancestor_chain(obj, objects)
    if chain is None:
        return None
    result = [float(v) for v in point]
    for node in chain:
        trs = node.get("local")
        if not trs:
            return None
        q = _quat_normalize(trs.get("rotation"))
        if (
            q is None
            or not _finite_vector(trs.get("position"), 3)
            or not _finite_vector(trs.get("scale"), 3)
        ):
            return None
        scaled = [a * float(b) for a, b in zip(result, trs["scale"])]
        rotated = _quat_rotate(q, scaled)
        result = [a + float(b) for a, b in zip(rotated, trs["position"])]
        if not all(math.isfinite(v) and abs(v) < 1_000_000 for v in result):
            return None
    return result


def world_position(obj, objects, trail=None):
    return transform_point(obj, [0.0, 0.0, 0.0], objects)


def world_rotation(obj, objects):
    transform = world_transform(obj, objects)
    return transform["rotation"] if transform else None


def world_scale(obj, objects):
    transform = world_transform(obj, objects)
    return transform["scale"] if transform else None


def _tree_record(data, pos=0, single=False):
    """Decode saved GameObjects and components from a serialized object tree.

    Scene component trees start with a count header but no stream signature. The
    global-object file starts with both signature/version and count headers. Older
    individual scene records contain exactly one GameObject and set `single=True`.
    """
    count = 1
    if not single:
        header, pos = message(data, pos)
        header = fields(header)
        if one(header, 1) == 1369164567:
            if one(header, 2) != 4:
                raise ValueError("Unsupported object stream version")
            header, pos = message(data, pos)
            header = fields(header)
        count = one(header, 1, 0)
    if count > 100000:
        raise ValueError("Too many saved objects")
    objects = []
    for _ in range(count):
        raw, pos = message(data, pos)
        obj = fields(raw)
        raw, pos = message(data, pos)
        components = {}
        component_enabled = {}
        component_count = one(fields(raw), 1, 0)
        if component_count > 10000:
            raise ValueError("Too many saved components")
        for _ in range(component_count):
            raw, pos = message(data, pos)
            header = fields(raw)
            name = text(header, 1)
            raw, pos = message(data, pos)
            payload = fields(raw, allow_nonfinite=True)
            # A GameObject can carry several components of one
            # type; game consumers use GetComponent, which
            # returns the first, so later duplicates must not
            # overwrite it.
            if name not in components:
                components[name] = payload
                component_enabled[name] = bool(one(header, 2, 0))
        transform = components.get("UnityEngine.Transform", {})
        local = None
        if 1 in transform:
            local = {
                "position": vector(one(transform, 1)),
                "rotation": vector(one(transform, 2), 4, [0, 0, 0, 1]),
                "scale": vector(one(transform, 3), 3, [1, 1, 1]),
            }
        objects.append(
            {
                "id": text(obj, 6),
                "parent": text(obj, 8),
                "class_id": text(obj, 7),
                "local": local,
                "components": components,
                "active": bool(one(obj, 2, 0)),
                "create_empty": bool(one(obj, 1, 0)),
                "override_prefab": bool(one(obj, 9, 0)),
                "merge_object": bool(one(obj, 10, 0)),
                "component_enabled": component_enabled,
            }
        )
    return objects, pos


def tree(data, single=False):
    objects, end = _tree_record(data, single=single)
    if end != len(data):
        raise ValueError("Unexpected trailing object data")
    return objects


def forest(data):
    """EntityCell.SerializeWaiterDataAsync concatenates unframed object trees.

    Serial/legacy data is one tree (possibly with a stream header); waiter data
    may have many. Parse every tree, never discard a valid prefix silently.
    """
    objects, pos = [], 0
    while pos < len(data):
        group, pos = _tree_record(data, pos)
        objects.extend(group)
        if len(objects) > 250000:
            raise ValueError("Too many cached objects")
    return objects


def unpack_cell(data):
    if not data.startswith(b"CMP\x00"):
        return data
    decoder = zlib.decompressobj()
    result = decoder.decompress(data[4:], LIMIT + 1)
    if len(result) > LIMIT or decoder.unconsumed_tail:
        raise ValueError("Decompressed cell exceeds supported size")
    if not decoder.eof or decoder.unused_data:
        raise ValueError("Invalid compressed cell stream")
    return result


def missing_cells_cache_batch_columns(folder):
    """Return absent X batch columns between the archives present in CellsCache.

    Only interior gaps are reported. Columns outside the span of archives in
    the save may be legitimate world-edge/void columns that the game never
    serialized, so claiming them missing would create false warnings in both
    games. A gap between present columns is different: neighbouring columns
    were serialized, but this column has no archive for Atlas to plot.
    """
    present = set()
    pattern = re.compile(r"^baked-batch-cells-(\d+)-grp\d+\.zip$")
    for archive in (folder / "CellsCache").glob("*.zip"):
        match = pattern.match(archive.name)
        if match:
            present.add(int(match.group(1)))
    # Loose temp-save bins are the same cells before the deep
    # storage copy zips them; their column is present too.
    loose = re.compile(r"^baked-batch-cells-(-?\d+)-(-?\d+)-(-?\d+)\.bin$")
    for entry in (folder / "CellsCache").glob("*.bin"):
        match = loose.match(entry.name)
        if match:
            present.add(int(match.group(1)))
    if len(present) < 2:
        return []
    return [
        column
        for column in range(min(present), max(present) + 1)
        if column not in present
    ]


def cached_objects(folder, coverage):
    objects = []
    total = 0
    cache_dir = folder / "CellsCache"
    loose = {entry.name: entry for entry in sorted(cache_dir.glob("*.bin"))}
    # A `<name>.bin.deleted` tombstone marks a cell deleted in
    # temporary storage; the deep-storage copy removes it from
    # the row zip. It only applies while the loose bin itself
    # is absent (SaveLoadManager.SaveToDeepStorageAsync).
    tombstoned = {
        entry.name[: -len(".deleted")]
        for entry in cache_dir.glob("*.bin.deleted")
    } - set(loose)

    def consume(name, compressed):
        nonlocal total
        if len(compressed) > LIMIT:
            raise ValueError("Cached cell exceeds supported size")
        raw = unpack_cell(compressed)
        total += len(raw)
        if total > 256 * 1024 * 1024:
            raise ValueError("Decompressed cached cells exceed supported size")
        header, offset = message(raw, 0)
        header = fields(header)
        if one(header, 1) not in (9, 10):
            coverage["skipped_records"] += 1
            if len(coverage["warnings"]) < 8:
                coverage["warnings"].append(
                    f"{name}: unsupported CellsCache "
                    f"version {one(header, 1)}; cell skipped"
                )
            return
        count = one(header, 2, 0)
        if count > 100000:
            raise ValueError("Too many cached cell records")
        for _ in range(count):
            record, offset = message(raw, offset)
            lengths = fields(record)
            for field in (3, 4, 5):
                length = one(lengths, field, 0)
                if length > LIMIT or offset + length > len(raw):
                    raise ValueError("Truncated cached object record")
                if length:
                    try:
                        group = (
                            forest(raw[offset : offset + length])
                            if field == 5
                            else tree(raw[offset : offset + length])
                        )
                        for obj in group:
                            obj["source"] = "cache"
                        objects.extend(group)
                        if len(objects) > 500000:
                            raise ValueError(
                                "Save has too many cached objects for Atlas"
                            )
                        coverage["records_read"] += 1
                    except ValueError as error:
                        if "too many cached objects" in str(error):
                            raise
                        coverage["skipped_records"] += 1
                        if len(coverage["warnings"]) < 8:
                            coverage["warnings"].append(f"{name}: {error}")
                offset += length
        if offset != len(raw):
            raise ValueError("Malformed cached cell record")

    for archive in sorted(cache_dir.glob("*.zip")):
        with zipfile.ZipFile(archive) as zf:
            if len(zf.infolist()) > 10000:
                raise ValueError("Too many cached cell files")
            for entry in zf.infolist():
                if not entry.filename.endswith(".bin"):
                    continue
                name = Path(entry.filename).name
                # The loose temp-save bin is newer than the zip
                # copy; a tombstone removes the zip entry.
                if name in loose or name in tombstoned:
                    continue
                if entry.file_size > LIMIT:
                    raise ValueError("Cached cell exceeds supported size")
                with zf.open(entry) as stream:
                    compressed = stream.read(LIMIT + 1)
                consume(name, compressed)
    for name, entry in loose.items():
        if entry.stat().st_size > LIMIT:
            raise ValueError("Cached cell exceeds supported size")
        with entry.open("rb") as stream:
            compressed = stream.read(LIMIT + 1)
        consume(name, compressed)
    return objects


def localized_json(path):
    """Read the game's JSONC without depending on sibling extraction modules.

    Rust embeds this reader and launches it with Python -c, so only standard
    library modules are available regardless of the current working directory.
    Preserve quoted strings while removing line and block comments.
    """
    source = path.read_text(encoding="utf-8-sig")
    source = re.sub(
        r'"(?:\\.|[^"\\])*"|//[^\n]*|/\*[\s\S]*?\*/',
        lambda match: "" if match[0].startswith(("//", "/*")) else match[0],
        source,
    )
    return json.loads(source, strict=False)


def _blueprint_names(data_dir):
    """Imported TechType -> localized name, or {} when unavailable."""
    rules = _imported_json(data_dir, "blueprint-rules.json") if data_dir else None
    names = (rules or {}).get("names") if isinstance(rules, dict) else None
    if not isinstance(names, dict):
        return {}
    return {
        str(tech): name
        for tech, name in names.items()
        if isinstance(name, str) and name
    }


def _humanised_tech(tech):
    """Last-resort display name from a TechType, never a class id."""
    spaced = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", " ", str(tech or ""))
    spaced = re.sub(r"(?<=[A-Za-z])(?=[0-9])", " ", spaced)
    return spaced.strip()


def display_name(label, fallback="Unknown item"):
    """Imported name for a label; raw class ids never display.

    A label whose name is just its TechType (entity identifiers
    carry no localized name) humanises that tech as a flagged
    fallback; blueprint names normally resolve it first in
    metadata_labels. No label at all is the generic fallback.
    """
    label = label or {}
    name = label.get("name") or ""
    tech = label.get("tech") or ""
    if name and name != tech:
        return name
    if tech:
        return _humanised_tech(tech) or fallback
    if name and not re.fullmatch(r"[0-9a-fA-F-]{36}", name):
        return name
    return fallback


# Supplement world-object names with localized inventory-only prefabs when the source game is still available.
def metadata_labels(data_dir, warnings=None):
    labels = {}
    blueprint_names = _blueprint_names(data_dir)
    if data_dir and (Path(data_dir) / "metadata.json").is_file():
        metadata = json.loads(
            (Path(data_dir) / "metadata.json").read_text(encoding="utf-8-sig")
        )
        labels = {item["id"]: item for item in metadata.get("types", [])}
        index_path = Path(data_dir) / "entity-identifiers.json"
        if index_path.is_file():
            for class_id, item in json.loads(
                index_path.read_text(encoding="utf-8-sig")
            ).items():
                tech = item.get("tech_name") or ""
                labels.setdefault(
                    class_id,
                    {
                        "name": blueprint_names.get(tech) or tech,
                        "tech": tech,
                        "prefab": "",
                    },
                )
    # WorldEntityInfo only indexes spawnable objects. Inventory-only prefabs
    # (for example starting supplies) are named through the selected game's catalog.
    manifest = Path(data_dir) / "manifest.json" if data_dir else None
    if manifest and manifest.is_file():
        try:
            game = Path(
                json.loads(manifest.read_text(encoding="utf-8-sig"))["source_game"]
            )
            catalog = game / "StreamingAssets/SNUnmanagedData/prefabs.db"
            language = (
                game / "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json"
            )
            if catalog.is_file() and language.is_file():
                localized = localized_json(language)
                normalize = lambda value: re.sub(r"[^a-z0-9]", "", value.lower())
                names = {
                    normalize(key): (key, value)
                    for key, value in localized.items()
                    if isinstance(value, str)
                    and not key.startswith(("Ency", "Tooltip"))
                }
                raw = catalog.read_bytes()
                count = struct.unpack_from("<i", raw)[0]
                if not 0 <= count <= 1000000:
                    raise ValueError("Invalid prefab catalog count")
                pos = 4
                for _ in range(count):
                    class_id, pos = message(raw, pos)
                    prefab, pos = message(raw, pos)
                    prefab = prefab.decode()
                    stem = Path(prefab).stem
                    match = names.get(normalize(stem))
                    if match:
                        tech, name = match
                        labels.setdefault(
                            class_id.decode(),
                            {"name": name, "tech": tech, "prefab": prefab},
                        )
        except (OSError, ValueError, KeyError, struct.error) as error:
            # Imported world names still work when the source game
            # has moved, but inventory-only names may be missing:
            # that is a partial read, not a complete one.
            if warnings is not None:
                warnings.append(
                    "Inventory item names could not be read from the "
                    f"source game ({error}); some items show generic names."
                )
    # Imported localized names win over a bare TechType wherever
    # the label source only proved identity, seeds included.
    for label in labels.values():
        tech = label.get("tech") or ""
        if tech in blueprint_names and label.get("name") in ("", tech):
            label["name"] = blueprint_names[tech]
    return labels


# Use serialized components to distinguish saved entities from editor/manager objects.
def object_kind(obj, labels):
    comp = obj["components"]
    if "PlayerTimeCapsule" in comp:
        return None  # Outgoing capsule editor, not a capsule placed in the world.
    if "Player" in comp:
        return "Player"
    if "EscapePod" in comp:
        return "Lifepod"
    meta = labels.get(obj["class_id"], {})
    signature = (
        meta.get("name", "") + " " + meta.get("prefab", "") + " " + meta.get("tech", "")
    ).lower()
    if "TimeCapsule" in comp or "timecapsule" in signature.replace(" ", "").replace(
        "_", ""
    ):
        return "Time capsule"
    if (
        any(
            key in comp
            for key in ("SeaMoth", "Seamoth", "Exosuit", "Vehicle", "SubRoot")
        )
        and "fragment" not in signature
    ):
        return "Vehicle"
    if "StorageContainer" in comp or "ItemsContainer" in comp:
        return "Storage"
    if any(name.endswith("WaterPark") for name in comp):
        return "Storage"
    if "Constructable" in comp or "Base" in comp:
        return "Base / constructed"
    return None


# Component -> ProtoMember holding its serialized equipment
# slot dictionary (slot name -> item object id). Items in
# these slots are equipped/in use, not crafting stock:
# Vehicle modules, Cyclops upgrade console, battery/power
# chargers, nuclear reactor rods and Cyclops decoys.
EQUIPMENT_SLOT_FIELDS = {
    "Vehicle": 5,
    "UpgradeConsole": 3,
    "Charger": 2,
    "BaseNuclearReactor": 5,
    "CyclopsDecoyLoadingTube": 2,
}


def equipped_item_ids(objects):
    result = set()
    for obj in objects.values():
        for component, field in EQUIPMENT_SLOT_FIELDS.items():
            payload = obj.get("components", {}).get(component)
            if payload is not None:
                result.update(_string_dict(payload, field).values())
    return result


def extract_host_equipment(objects, labels):
    """Installed equipment-slot items per host object.

    Every component carrying a serialized slot dictionary
    (vehicle modules and arms, Cyclops upgrade console and
    decoy tube, battery/power-cell chargers, nuclear reactor
    rods) contributes one record per filled slot. Player
    equipment is separate (Inventory slots). Scanner-room
    upgrade modules are not equipment slots: they live in the
    functionality node's StorageContainer and arrive through
    containers. ancestor_ids lets a base piece or structure
    claim equipment hosted on a descendant node.
    """
    records = []
    cyclops_roots = _cyclops_root_ids(objects)
    for uid, obj in objects.items():
        for component, field in EQUIPMENT_SLOT_FIELDS.items():
            payload = obj.get("components", {}).get(component)
            if payload is None:
                continue
            for slot, item_id in sorted(_string_dict(payload, field).items()):
                item = objects.get(item_id)
                if item is None:
                    continue
                meta = labels.get(item.get("class_id"), {})
                records.append(
                    {
                        "host_id": uid,
                        "ancestor_ids": _ancestor_ids(obj, objects),
                        "owner_id": owner_id(obj, objects, labels, cyclops_roots),
                        "component": component,
                        "slot": slot,
                        "id": item_id,
                        "tech": meta.get("tech") or "",
                        "name": display_name(meta),
                        "state": extract_state(item),
                    }
                )
    return records


# Proven serialized state fields (ProtoMember numbers from the
# game classes). Only finite values enter the snapshot; absent
# fields stay absent rather than becoming invented defaults.
# EnergyMixin.energy is -1 until first powered, a sentinel, not
# a charge level, so -1 is omitted for both energy fields.
def extract_state(obj):
    comp = obj.get("components", {})
    state = {}

    def put(key, component, field, omit=None):
        payload = comp.get(component)
        if payload is None or field not in payload:
            return
        value = finite_value(one(payload, field))
        if value is None or (omit is not None and value == omit):
            return
        state[key] = value

    put("charge", "Battery", 2)
    put("capacity", "Battery", 3)
    put("energy", "EnergyMixin", 1, omit=-1)
    put("max_energy", "EnergyMixin", 2, omit=-1)
    put("health", "LiveMixin", 1)
    put("decay_start", "Eatable", 1)
    put("oxygen", "Oxygen", 1)
    for key, component in (("label_text", "ColoredLabel"), ("sign_text", "Sign")):
        if component in comp:
            text_value = _text_field(comp[component], 2)
            if text_value:
                state[key] = text_value
    return state


def custom_name(obj):
    """Player-written name on this object, or "" when none is saved.

    ColoredLabel/Sign text, beacon label and vehicle/sub name are
    the editable fields; imported type names are not custom names.
    """
    comp = obj.get("components", {})
    for component in ("ColoredLabel", "Sign", "Beacon", "Vehicle", "SubRoot"):
        if component in comp:
            value = _text_field(comp[component], 2)
            if value:
                return value
    return ""


CONTAINER_COMPONENTS = (
    "StorageContainer",
    "SeamothStorageContainer",
    "ItemsContainer",
)

# Code-built containers with no serialized container component:
# their contents still belong in inspect_items, grouped by the
# host object id, for the UI to size from game rules. EscapePod
# storage is code-built on the pod itself; a serialized child
# locker, when a save has one, is nearer and wins as host.
# Planter is not here: it has no ProtoMember and never serializes,
# so a saved planter is its serialized StorageContainer host,
# detected structurally from its ancestors below.
CODE_CONTAINER_COMPONENTS = ("BaseBioReactor", "EscapePod")

# Explicit component -> TechType identities for container hosts
# whose class id proves no tech (base generator children and
# code-built hosts). The component may sit on the host node or an
# ancestor: scanner storage is a child of the functionality node,
# the lifepod locker a child of the pod. Names still come from
# imported blueprint names for these techs, never from this table.
HOST_COMPONENT_TECHS = {
    "FiltrationMachine": "BaseFiltrationMachine",
    "BaseBioReactor": "BaseBioReactor",
    "BaseNuclearReactor": "BaseNuclearReactor",
    "MapRoomFunctionality": "BaseMapRoom",
    "EscapePod": "EscapePod",
    "CyclopsLocker": "CyclopsLocker",
}


def _waterpark_component(obj):
    """Alien containment component name on this object, or None.

    LargeRoomWaterPark and RoomWaterPark are the containment
    hosts; WaterParkCreature/Data ride on creatures and do not
    end with WaterPark, so they never match.
    """
    for name in obj.get("components", {}):
        if name.endswith("WaterPark"):
            return name
    return None


def _host_tech_name(obj, objects, labels, names, owner=None):
    """(tech, name, planter) for a container host.

    The Planter component never serializes, so plant-placement
    storage is detected structurally: a StorageContainer host
    under a WaterPark/LargeRoomWaterPark ancestor is the alien
    containment planter (tech BaseWaterPark, whose imported
    container size grids it), distinct from the containment
    capacity record on the WaterPark node itself. A Planter
    component in the chain, when one is present, also marks a
    planter without overriding a labelled planter tech.

    Other host techs come from a known host component on the host
    or an ancestor (scanner functionality, lifepod, filtration),
    which wins over a generic label tech for a built-in host; a
    player-built host (Constructable) keeps its label tech, so a
    locker built inside a Cyclops stays a Locker. A built-in
    Cyclops locker carries no serialized CyclopsLocker component
    either, so a techless, non-constructable storage host owned
    by a Cyclops is the built-in locker.
    """
    meta = labels.get(obj.get("class_id"), {})
    tech = meta.get("tech") or ""
    comp = obj.get("components", {})
    chain = _ancestor_chain(obj, objects) or [obj]
    ancestors = chain[1:]
    constructable = any(
        name in comp for name in ("Constructable", "ConstructableBase")
    )
    waterpark_ancestor = any(
        _waterpark_component(node) for node in ancestors
    )
    planter = bool(
        not _waterpark_component(obj)
        and (
            waterpark_ancestor
            or any(
                "Planter" in node.get("components", {})
                or "LargeRoomWaterParkPlanter" in node.get("components", {})
                for node in chain
            )
        )
    )
    if _waterpark_component(obj) or waterpark_ancestor:
        tech = "BaseWaterPark"
    elif not constructable:
        for node in chain:
            node_comp = node.get("components", {})
            host_tech = next(
                (
                    HOST_COMPONENT_TECHS[component]
                    for component in HOST_COMPONENT_TECHS
                    if component in node_comp
                ),
                None,
            )
            if host_tech:
                tech = host_tech
                break
        else:
            owner_node = objects.get(owner) if owner else None
            if (
                not tech
                and "StorageContainer" in comp
                and owner_node is not None
                and (
                    structure_kind(owner_node, labels) == "Cyclops"
                    or (
                        "SubRoot" in owner_node.get("components", {})
                        and "Base" not in owner_node.get("components", {})
                    )
                )
            ):
                tech = "CyclopsLocker"
    name = (names or {}).get(tech) or display_name(
        {"tech": tech, "name": meta.get("name") or ""}, ""
    )
    if tech == "CyclopsLocker" and not (names or {}).get(tech):
        # A component identity used as the size key, not a
        # TechType with an imported name; the section title
        # falls back to Storage in the UI.
        name = meta.get("name") or ""
        if name == tech:
            name = ""
    return tech, name, planter


def _has_host_ancestor(obj, objects):
    """Whether an ancestor carries a container-host identity."""
    chain = _ancestor_chain(obj, objects) or []
    return any(
        _waterpark_component(node)
        or any(
            component in node.get("components", {})
            for component in HOST_COMPONENT_TECHS
        )
        for node in chain[1:]
    )


def _sibling_orders(objs):
    """id -> index among objects sharing the same parent, in
    encounter order. This is the saved hierarchy/child order;
    no grid coordinates are serialized for container items."""
    counts = {}
    orders = {}
    for obj in objs:
        uid = obj.get("id")
        if not uid or uid in orders:
            continue
        parent = obj.get("parent") or ""
        orders[uid] = counts.get(parent, 0)
        counts[parent] = orders[uid] + 1
    return orders


def _nearest_ancestor(obj, objects, predicate):
    chain = _ancestor_chain(obj, objects)
    if not chain:
        return None
    for node in chain[1:]:
        if predicate(node):
            return node
    return None


def _container_host(obj, objects):
    """Nearest strict ancestor carrying a container component
    (serialized or code-built), or None."""
    return _nearest_ancestor(
        obj,
        objects,
        lambda node: _waterpark_component(node) is not None
        or any(
            name in node.get("components", {})
            for name in CONTAINER_COMPONENTS + CODE_CONTAINER_COMPONENTS
        ),
    )


def _waterpark_capacities(objects, labels):
    """WaterPark host id -> size-unit capacity, 10 per level.

    Height is derived from the save: containment hosts sharing
    an owner and world XZ column stack one level per distinct
    world Y. A host with no resolved position counts one level.
    """
    columns = {}
    hosts = {}
    for uid, obj in objects.items():
        if not _waterpark_component(obj):
            continue
        position = world_position(obj, objects)
        hosts[uid] = position
        if position:
            key = (
                owner_id(obj, objects, labels),
                round(position[0], 1),
                round(position[2], 1),
            )
            columns.setdefault(key, set()).add(round(position[1], 1))
    capacities = {}
    for uid, position in hosts.items():
        height = 1
        if position:
            key = (
                owner_id(objects[uid], objects, labels),
                round(position[0], 1),
                round(position[2], 1),
            )
            height = max(1, len(columns.get(key, ())))
        capacities[uid] = 10 * height
    return capacities


def extract_containers(objects, labels, inspect_items=(), names=None):
    """One record per container host.

    Covers serialized hosts (base lockers, Cyclops built-in
    lockers, vehicle storage modules, deployable lockers),
    alien containment hosts, and the lifepod's code-built
    storage when no serialized child locker carries it.
    item_ids are the direct contents in saved child order;
    nested items (a battery in a tool) are reached through
    inspect_items parent_id, not listed here. Containment
    records carry capacity in size units, not a grid.
    """
    item_ids = {item["id"] for item in inspect_items}
    direct = {}
    for item in inspect_items:
        container_id = item.get("container_id")
        # Direct contents only: an item nested inside another
        # item (through any intermediate slot/storage node) is
        # reached through that item, not listed in the grid.
        ancestors = item.get("ancestor_ids") or (
            [item["parent_id"]] if item.get("parent_id") else []
        )
        # The container host itself may be an item (storage
        # module); only an item between this item and that host
        # makes it nested rather than direct.
        if container_id in ancestors:
            ancestors = ancestors[: ancestors.index(container_id)]
        if container_id and not any(a in item_ids for a in ancestors):
            direct.setdefault(container_id, []).append(item["id"])
    capacities = _waterpark_capacities(objects, labels)
    cyclops_roots = _cyclops_root_ids(objects)
    # Lifepods whose storage is a serialized descendant host
    # need no synthetic record; the descendant is the host and
    # the pod its owner.
    pods_with_serialized = set()
    for obj in objects.values():
        if not any(name in obj.get("components", {}) for name in CONTAINER_COMPONENTS):
            continue
        chain = _ancestor_chain(obj, objects) or []
        for node in chain[1:]:
            if "EscapePod" in node.get("components", {}):
                pods_with_serialized.add(node["id"])
    containers = []
    seen_ids = set()

    def add(uid, obj, component, owner):
        record_id = uid
        if record_id in seen_ids:
            record_id = f"{uid}:{component}"
        seen_ids.add(record_id)
        tech, name, planter = _host_tech_name(
            obj, objects, labels, names, owner
        )
        record = {
            "id": record_id,
            "host_id": uid,
            "ancestor_ids": _ancestor_ids(obj, objects),
            "owner_id": owner,
            "tech": tech,
            "name": name,
            "component": component,
            "position": world_position(obj, objects),
            "item_ids": direct.get(record_id, []),
        }
        if planter and component in CONTAINER_COMPONENTS:
            # Plant-placement storage: seeds/planted items,
            # distinct from a creature capacity list.
            record["planter"] = True
        if uid in capacities and component.endswith("WaterPark"):
            record["capacity"] = capacities[uid]
        containers.append(record)

    for uid, obj in objects.items():
        comp = obj.get("components", {})
        for component in CONTAINER_COMPONENTS:
            if component in comp:
                add(
                    uid, obj, component,
                    owner_id(obj, objects, labels, cyclops_roots),
                )
        waterpark = _waterpark_component(obj)
        if waterpark:
            add(
                uid, obj, waterpark,
                owner_id(obj, objects, labels, cyclops_roots),
            )
        if "EscapePod" in comp and uid not in pods_with_serialized:
            add(uid, obj, "EscapePod", uid)
    return containers


def extract_inspect_items(objects, labels, kinds, stored, groups, player_id):
    """Every owned pickupable for inspection, crafting ledger aside.

    groups is [(scope, [objects])] for the player's serialized
    inventory/equipment/pending trees. World items follow in
    encounter order: equipped slot items, then stored/container
    contents. Loose world loot is excluded (map_objects covers
    it). Nested items keep their raw parent_id, so a battery in
    a tool is found by walking parent_id to the tool's row.
    """
    result = []
    seen = set()
    cyclops_roots = _cyclops_root_ids(objects)
    world_orders = _sibling_orders(objects.values())
    # Parent map across the player trees and the world objects,
    # for ancestor chains of tree items whose parents are not
    # world objects.
    tree_objects = {}
    for _scope, group in groups:
        for obj in group:
            if obj.get("id"):
                tree_objects[obj["id"]] = obj

    def ancestor_ids(obj):
        chain = _ancestor_ids(obj, objects)
        if chain:
            return chain
        ids = []
        seen_ids = {obj.get("id")}
        parent = obj.get("parent")
        while parent and parent not in seen_ids and len(ids) < 256:
            ids.append(parent)
            seen_ids.add(parent)
            node = tree_objects.get(parent) or objects.get(parent)
            parent = node.get("parent") if node else None
        return ids

    def add(obj, scope, order, container_id, owner):
        uid = obj.get("id")
        if not uid or uid in seen or "Pickupable" not in obj["components"]:
            return
        seen.add(uid)
        label = labels.get(obj.get("class_id"), {})
        result.append(
            {
                "id": uid,
                "tech": label.get("tech", ""),
                "name": display_name(label),
                "class_id": obj.get("class_id") or "",
                "parent_id": obj.get("parent") or None,
                "ancestor_ids": ancestor_ids(obj),
                "container_id": container_id,
                "owner_id": owner,
                "scope": scope,
                "order": order,
                "state": extract_state(obj),
            }
        )

    for scope, group in groups:
        orders = _sibling_orders(group)
        for obj in group:
            add(obj, scope, orders.get(obj.get("id"), 0), None, player_id)

    equipped = equipped_item_ids(objects)
    for uid, obj in objects.items():
        if "Pickupable" not in obj["components"]:
            continue
        host = _container_host(obj, objects)
        if uid in equipped:
            scope = "equipped"
        elif host is not None or uid in stored:
            scope = "storage"
        else:
            continue
        owner = owner_id(obj, objects, labels, cyclops_roots)
        if owner is None:
            owner = host["id"] if host is not None else None
        if owner is None:
            owner_node = _nearest_ancestor(
                obj,
                objects,
                lambda node: kinds.get(node["id"])
                in ("Storage", "Vehicle", "Lifepod", "Time capsule"),
            )
            owner = owner_node["id"] if owner_node is not None else None
        add(
            obj,
            scope,
            world_orders.get(uid, 0),
            host["id"] if host is not None else None,
            owner,
        )
    # Nested items with no container/equipment route of their
    # own (a battery in a loose tool, an item loaded in a loose
    # propulsion cannon, contents of a container item inside
    # another item): include recursively through ancestor
    # chains, however deep. The host item itself may be loose
    # world loot reached as a map object, so any pickupable
    # ancestor qualifies, not only an included one.
    pickupable_ids = {
        uid
        for uid, obj in objects.items()
        if "Pickupable" in obj["components"]
    }
    changed = True
    while changed:
        changed = False
        for uid, obj in objects.items():
            if uid in seen or "Pickupable" not in obj["components"]:
                continue
            ancestors = _ancestor_ids(obj, objects)
            if not any(ancestor in pickupable_ids for ancestor in ancestors):
                continue
            host = _container_host(obj, objects)
            owner = owner_id(obj, objects, labels, cyclops_roots)
            if owner is None:
                owner = host["id"] if host is not None else None
            add(
                obj,
                "nested",
                world_orders.get(uid, 0),
                host["id"] if host is not None else None,
                owner,
            )
            changed = True
    return result


def inventory_ownership(objects, kinds, labels):
    """Resolve pickupables through child identifiers to their owning containers.

    This runs after scene and cache records are combined. Nested storage can be
    exposed individually while its vehicle/lifepod also lists the contained items.
    """
    owners = {
        uid
        for uid, kind in kinds.items()
        if kind in ("Storage", "Vehicle", "Lifepod", "Time capsule")
    }
    contents = {uid: [] for uid in owners}
    stored = set()
    equipped = equipped_item_ids(objects)
    for uid, item in objects.items():
        if "Pickupable" not in item["components"]:
            continue
        current = item["parent"]
        seen = {uid}
        while (
            current and current in objects and current not in seen and len(seen) < 256
        ):
            seen.add(current)
            if current in owners:
                # Equipped gear stays "stored" so it does not
                # plot as a loose world object, but it is not
                # container contents.
                if uid not in equipped and not _waterpark_component(
                    objects[current]
                ):
                    contents[current].append(
                        display_name(labels.get(item["class_id"], {}))
                    )
                stored.add(uid)
            current = objects[current]["parent"]
    return contents, stored


def inventory_ledger(objects, kinds, labels, player_groups):
    """One row per owned pickupable, never the aggregate vehicle+locker lists.

    Only the nearest actual container owns a world item. Unopened time capsules,
    loose world loot, equipment and queued items are not available crafting stock.
    """
    result = []
    seen = set()
    equipped = equipped_item_ids(objects)
    world_orders = _sibling_orders(objects.values())
    player_orders = _sibling_orders(player_groups)

    def add(obj, owner, scope, order, container_id):
        uid = obj.get("id")
        if not uid or uid in seen or "Pickupable" not in obj["components"]:
            return
        seen.add(uid)
        label = labels.get(obj["class_id"], {})
        result.append(
            dict(
                id=uid,
                owner=owner,
                scope=scope,
                tech=label.get("tech", ""),
                name=display_name(label),
                quantity=1,
                class_id=obj.get("class_id") or "",
                parent_id=obj.get("parent") or None,
                container_id=container_id,
                order=order,
                state=extract_state(obj),
            )
        )

    for obj in player_groups:
        add(obj, "Player", "player", player_orders.get(obj.get("id"), 0), None)
    for obj in objects.values():
        if obj.get("id") in equipped:
            continue
        current = obj["parent"]
        visited = set()
        while (
            current
            and current in objects
            and current not in visited
            and len(visited) < 256
        ):
            visited.add(current)
            kind = kinds.get(current, "")
            if kind == "Time capsule":
                break
            if kind in ("Storage", "Vehicle", "Lifepod"):
                if _waterpark_component(objects[current]):
                    break
                host = _container_host(obj, objects)
                add(
                    obj,
                    current,
                    "storage",
                    world_orders.get(obj.get("id"), 0),
                    host["id"] if host is not None else None,
                )
                break
            current = objects[current]["parent"]
    return result


def _imported_json(data_dir, name):
    if not data_dir:
        return None
    path = Path(data_dir) / name
    if not path.is_file():
        return None
    try:
        return json.loads(path.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError):
        return None


def save_labels(data_dir, result, metadata):
    """Resolve raw save IDs to imported names for display.

    Numeric TechType IDs resolve through the imported blueprint rules
    (TechType enum plus localized names), falling back to entity
    identifiers and world metadata. String entry keys resolve through
    imported encyclopedia and event titles. Only IDs present in this
    save are emitted; unresolved IDs stay raw in the UI. No name is
    invented: every label comes from imported game data.
    """
    wanted = set()
    for key in ("known_tech", "analyzed_tech", "scanned_tech"):
        wanted.update(v for v in result.get(key, []) if isinstance(v, int))
    for entry in result.get("partial_scans", []):
        if isinstance(entry.get("tech"), int):
            wanted.add(entry["tech"])
    tech_by_id = {}
    names = {}
    routes = {}
    rules = _imported_json(data_dir, "blueprint-rules.json") or {}
    if isinstance(rules, dict):
        for tech, number in (rules.get("tech_ids") or {}).items():
            if isinstance(number, int):
                tech_by_id.setdefault(number, tech)
        names = {
            tech: name
            for tech, name in (rules.get("names") or {}).items()
            if isinstance(name, str) and name.strip()
        }
        for target, entries in (rules.get("blueprints") or {}).items():
            for route in entries or []:
                if isinstance(route, dict) and route.get("kind") == "scan":
                    source = route.get("tech")
                    if source and source not in routes:
                        routes[source] = {
                            "target": target,
                            "required": route.get("count") or 1,
                        }
    identifiers = _imported_json(data_dir, "entity-identifiers.json") or {}
    if isinstance(identifiers, dict):
        for item in identifiers.values():
            if isinstance(item, dict) and isinstance(item.get("tech_id"), int):
                if item.get("tech_name"):
                    tech_by_id.setdefault(item["tech_id"], item["tech_name"])
    meta_names = {}
    for item in (metadata or {}).values():
        if isinstance(item, dict) and item.get("tech") and item.get("name"):
            meta_names.setdefault(item["tech"], item["name"])
    tech_labels = {}
    for number in sorted(wanted):
        tech = tech_by_id.get(number)
        if not tech:
            continue
        label = {"tech": tech, "name": names.get(tech) or meta_names.get(tech) or tech}
        if tech in routes:
            label.update(routes[tech])
        tech_labels[str(number)] = label
    entry_labels = {}
    encyclopedia = _imported_json(data_dir, "encyclopedia.json") or {}
    if isinstance(encyclopedia, dict):
        for entry in encyclopedia.get("entries") or []:
            if isinstance(entry, dict) and entry.get("id") and entry.get("title"):
                entry_labels.setdefault(entry["id"], entry["title"])
    events = _imported_json(data_dir, "events.json") or {}
    if isinstance(events, dict):
        for event in events.get("events") or []:
            if isinstance(event, dict) and event.get("id") and event.get("title"):
                title = str(event["title"]).splitlines()[0].strip()
                if title:
                    entry_labels.setdefault(event["id"], title)
                    entry_labels.setdefault(f"OnPlay{event['id']}", title)
    present = set()
    for key in ("encyclopedia", "pda_log", "pending_radio", "completed_goals"):
        present.update(v for v in result.get(key, []) if isinstance(v, str))
    present.update(
        entry["goal"]
        for entry in result.get("scheduled", [])
        if isinstance(entry, dict) and isinstance(entry.get("goal"), str)
    )
    return {
        "tech_labels": tech_labels,
        "entry_labels": {k: v for k, v in entry_labels.items() if k in present},
    }


SLOT_TYPE_NAMES = ("Small", "Medium", "Large", "Tall", "Creature")

PING_TYPES = {
    0: "None",
    1: "Lifepod",
    2: "Seamoth",
    3: "Cyclops",
    4: "Exosuit",
    5: "Rocket",
    6: "Beacon",
    7: "Signal",
    8: "MapRoomCamera",
    9: "Sunbeam",
    10: "Base",
    20: "ControlRoom",
}
PING_TYPE_VALUES = {name: value for value, name in PING_TYPES.items()}


def _text_field(payload, key):
    value = one(payload or {}, key, b"")
    if isinstance(value, bytes):
        try:
            return value.decode("utf-8")
        except UnicodeDecodeError:
            return ""
    return value if isinstance(value, str) else ""


def _string_dict(payload, key):
    result = {}
    for raw in (payload or {}).get(key, []):
        if not isinstance(raw, bytes):
            continue
        try:
            pair = fields(raw, allow_nonfinite=True)
        except ValueError:
            continue
        name = _text_field(pair, 1)
        if name:
            result[name] = _text_field(pair, 2)
    return result


def _component_text(obj, component, key):
    return _text_field(obj.get("components", {}).get(component, {}), key)


def _chain_objects(obj, objects):
    return _ancestor_chain(obj, objects) or []


def _is_active_in_hierarchy(obj, objects):
    chain = _ancestor_chain(obj, objects)
    return bool(chain) and all(node.get("active", True) for node in chain)


# Serialized components that only a Cyclops carries. The root's
# own isCyclops flag does not serialize, and its class id may
# resolve no label at all, so the root is proven structurally:
# a SubRoot node with no Base component and Cyclops descendants.
CYCLOPS_COMPONENTS = frozenset({
    "CyclopsDestructionEvent",
    "CyclopsMotorMode",
    "CyclopsHelmHUDManager",
    "CyclopsExternalDamageManager",
    "CyclopsDecoyLoadingTube",
    "UpgradeConsole",
})


def _cyclops_root_ids(objects):
    """Ids of SubRoot nodes proven Cyclops by their descendants."""
    roots = set()
    for obj in objects.values():
        if not obj.get("components", {}).keys() & CYCLOPS_COMPONENTS:
            continue
        chain = _ancestor_chain(obj, objects) or []
        for node in chain[1:]:
            comp = node.get("components", {})
            if "SubRoot" in comp and "Base" not in comp:
                roots.add(node["id"])
    return roots


def structure_kind(obj, labels=None, cyclops_roots=None):
    """Seamoth/PrawnSuit/Cyclops/Lifepod from saved components/metadata.

    cyclops_roots is _cyclops_root_ids(objects) when the caller
    has the whole object set; without it a label-less Cyclops
    root cannot be proven and only its component-carrying child
    nodes qualify.
    """
    comp = obj.get("components", {})
    if "EscapePod" in comp:
        return "Lifepod"
    if "SeaMoth" in comp or "Seamoth" in comp:
        return "Seamoth"
    if "Exosuit" in comp:
        return "PrawnSuit"
    meta = (labels or {}).get(obj.get("class_id"), {})
    tech = str(meta.get("tech") or "")
    prefab = str(meta.get("prefab") or "")
    signature = f"{tech} {prefab} {meta.get('name') or ''}".lower()
    if "Base" in comp:
        return None
    if comp.keys() & CYCLOPS_COMPONENTS:
        return "Cyclops"
    if "SubRoot" in comp and (
        tech == "Cyclops"
        or "cyclops" in signature.replace("_", "")
        or (cyclops_roots is not None and obj.get("id") in cyclops_roots)
    ):
        return "Cyclops"
    if tech == "Seamoth":
        return "Seamoth"
    if tech == "Exosuit":
        return "PrawnSuit"
    if tech == "EscapePod":
        return "Lifepod"
    return None


def _is_owner_node(obj, labels, cyclops_roots=None):
    return bool(
        structure_kind(obj, labels, cyclops_roots)
        or "Base" in obj.get("components", {})
    )


def owner_id(obj, objects, labels, cyclops_roots=None):
    """Owning base/vehicle/lifepod ancestor id, or None.

    The nearest owner ancestor, except that child nodes of one
    structure can themselves carry that structure's components
    (Cyclops helm/decoy/upgrade-console nodes qualify as
    Cyclops), so same-kind owner ancestors collapse to the
    outermost one: the structure record the UI lists, which for
    a Cyclops is its SubRoot root even when that root resolves
    no label. A different-kind owner in between (a docked
    vehicle inside a Cyclops) is the owner and stops the walk.
    """
    chain = _ancestor_chain(obj, objects)
    if not chain:
        return None
    if cyclops_roots is None and any(
        "SubRoot" in node.get("components", {})
        and "Base" not in node.get("components", {})
        for node in chain[1:]
    ):
        cyclops_roots = _cyclops_root_ids(objects)
    owner = None
    owner_kind = None
    for node in chain[1:]:
        kind = structure_kind(node, labels, cyclops_roots)
        if kind is None and "Base" in node.get("components", {}):
            kind = "Base"
        if kind is None:
            continue
        if owner is None:
            owner, owner_kind = node["id"], kind
        elif kind == owner_kind:
            owner = node["id"]
        else:
            break
    return owner


def _attached(obj):
    payload = obj.get("components", {}).get("Pickupable")
    return bool(payload is not None and one(payload, 6, 0))


def _localised(save_map, key, fallback=""):
    localisation = (save_map or {}).get("localisation") or {}
    value = localisation.get(key) if isinstance(localisation, dict) else None
    return value if isinstance(value, str) and value else fallback


def _ping_custom_name(chain):
    """Player-written ping name separable from the generic label."""
    for node in chain:
        comp = node.get("components", {})
        if "Rocket" in comp:
            value = _component_text(node, "Rocket", 5)
            if value:
                return value
        value = custom_name(node)
        if value:
            return value
    return ""


def _ping_label(chain, ping_type, save_map, labels):
    # Owner-specific saved labels first; localisation keys are game keys,
    # never invented display text. Ping<Type> is the game's generic key.
    for node in chain:
        comp = node.get("components", {})
        if "Beacon" in comp:
            label = _component_text(node, "Beacon", 2)
            if label:
                return label
        if "SignalPing" in comp:
            key = _component_text(node, "SignalPing", 2)
            if key:
                return _localised(save_map, key, key)
        if "MapRoomCamera" in comp:
            number = one(comp["MapRoomCamera"], 2, 0)
            template = _localised(save_map, "MapRoomCameraInfo", "")
            if template:
                return template.replace("{0}", str(number))
            return f"MapRoomCameraInfo {number}".strip()
        if "Rocket" in comp:
            label = _component_text(node, "Rocket", 5)
            if label:
                return label
        if "Vehicle" in comp or "SeaMoth" in comp or "Exosuit" in comp:
            label = _component_text(node, "Vehicle", 2)
            if label:
                return label
            if "SeaMoth" in comp:
                return _localised(save_map, "SeamothDefaultName", "Seamoth")
            if "Exosuit" in comp:
                return _localised(save_map, "ExosuitDefaultName", "Exosuit")
        if "SubRoot" in comp:
            label = _component_text(node, "SubRoot", 2)
            if label:
                return label
    return _localised(save_map, f"Ping{ping_type}", ping_type)


def _fallback_ping_type(chain, labels, cyclops_roots=None):
    for node in chain:
        comp = node.get("components", {})
        if "SignalPing" in comp or "Signal" in comp:
            return "Signal"
        if "Beacon" in comp or "BeaconLabel" in comp:
            return "Beacon"
        if "EscapePod" in comp:
            return "Lifepod"
        if "SeaMoth" in comp or "Seamoth" in comp:
            return "Seamoth"
        if "Exosuit" in comp:
            return "Exosuit"
        if "Rocket" in comp:
            return "Rocket"
        if "MapRoomCamera" in comp:
            return "MapRoomCamera"
        if structure_kind(node, labels, cyclops_roots) == "Cyclops":
            return "Cyclops"
        if "Base" in comp:
            return "Base"
    return None


def _ping_metadata(chain, save_map):
    if not isinstance(save_map, dict):
        return {}
    prefabs = save_map.get("ping_prefabs") or {}
    if isinstance(prefabs, dict):
        for node in chain:
            record = prefabs.get(node.get("class_id"))
            if isinstance(record, dict):
                return record
    components = save_map.get("ping_components") or {}
    if isinstance(components, dict):
        # SignalPing first: a dict-order match could otherwise
        # return Beacon metadata (origin,
        # colour, manager display) for a story signal.
        for wanted in ("SignalPing", None):
            for node in chain:
                for name in node.get("components", {}):
                    if wanted is not None and name != wanted:
                        continue
                    record = components.get(name)
                    if isinstance(record, dict):
                        return record
    return {}


def _metadata_ping_type(metadata):
    name = metadata.get("ping_type")
    value = metadata.get("ping_type_value")
    if isinstance(name, str) and name in PING_TYPE_VALUES:
        return name, PING_TYPE_VALUES[name]
    if isinstance(value, int) and value in PING_TYPES:
        return PING_TYPES[value], value
    return None, None


def extract_signals(objects, labels, stored, save_map, coverage, equipment_objects=(), equipment_slots=None):
    """Save-present PDA signals from canonical PingInstance records.

    Equipped Signal chips and the active Sunbeam countdown are the only
    synthesized records: the game creates those pings at runtime and does
    not save a PingInstance for them.
    """
    signals = []
    cyclops_roots = _cyclops_root_ids(objects)
    seen_guids = set()
    seen_ids = set()
    unknown = 0

    def add(record):
        if not record.get("guid"):
            record.pop("guid", None)
        if record.get("owner_id") is None:
            record.pop("owner_id", None)
        if not record.get("custom_name"):
            record.pop("custom_name", None)
        guid = record.get("guid") or ""
        if guid and guid in seen_guids:
            return
        if record["id"] in seen_ids:
            return
        if guid:
            seen_guids.add(guid)
        seen_ids.add(record["id"])
        signals.append(record)

    for uid in sorted(objects):
        obj = objects[uid]
        payload = obj.get("components", {}).get("PingInstance")
        if payload is None:
            continue
        if not obj.get("component_enabled", {}).get("PingInstance", False):
            continue
        if not _is_active_in_hierarchy(obj, objects):
            continue
        chain = _chain_objects(obj, objects)
        # A beacon (or camera/chip) carried in inventory/storage is not a
        # deployed world ping. Pickupable._attached is the game's state.
        owner_chain = chain
        beacon_node = next(
            (n for n in chain if "Beacon" in n.get("components", {})), None
        )
        if beacon_node is not None and (
            _attached(beacon_node) or beacon_node["id"] in stored
        ):
            continue
        if any(node["id"] in stored or _attached(node) for node in chain):
            continue
        metadata = _ping_metadata(chain, save_map)
        ping_type, ping_value = _metadata_ping_type(metadata)
        if any(
            node.get("components", {}).keys() & {"SignalPing", "Signal"}
            for node in chain
        ):
            # Story signals (wrecked lifepods included) are SignalPing
            # objects, and Signal chips spawn the Signal ping prefab;
            # their PingInstance is PingType.Signal in game, whatever
            # component metadata the chain also matches.
            ping_type, ping_value = "Signal", PING_TYPE_VALUES["Signal"]
        if ping_type is None:
            ping_type = _fallback_ping_type(chain, labels, cyclops_roots)
            ping_value = PING_TYPE_VALUES.get(ping_type)
        if ping_type is None or ping_value is None or ping_type == "None":
            unknown += 1
            continue
        # Position: SignalPing.pos is authoritative for story signals;
        # otherwise the imported origin offset in ping-object space, else
        # the ping object's own world position.
        position = None
        signal_ping = next(
            (n for n in chain if "SignalPing" in n.get("components", {})), None
        )
        if signal_ping is not None:
            raw_pos = one(signal_ping["components"]["SignalPing"], 3, b"")
            candidate = vector(raw_pos)
            if _finite_vector(candidate, 3):
                position = [float(v) for v in candidate]
        if position is None:
            origin = metadata.get("origin")
            if _finite_vector(origin, 3):
                position = transform_point(obj, [float(v) for v in origin], objects)
            else:
                position = world_position(obj, objects)
        if position is None:
            unknown += 1
            continue
        color = one(payload, 3, metadata.get("default_color_index", 0))
        if not isinstance(color, int) or not 0 <= color <= 4:
            color = 0
        owner = None
        owner_class = metadata.get("owner_class_id")
        if owner_class:
            owner = next(
                (n["id"] for n in chain if n.get("class_id") == owner_class), None
            )
        if owner is None:
            # Nearest ancestor (or self) carrying an owner component, else
            # nearest structure/base ancestor, else the ping object itself.
            owner_components = {
                "Beacon", "BeaconLabel", "SignalPing", "EscapePod", "SeaMoth",
                "Seamoth", "Exosuit", "Vehicle", "SubRoot", "Rocket",
                "MapRoomCamera", "Base",
            }
            owner_node = next(
                (
                    n
                    for n in chain
                    if n.get("components", {}).keys() & owner_components
                    or structure_kind(n, labels, cyclops_roots)
                ),
                obj,
            )
            owner = owner_node["id"]
        add(
            {
                "id": uid,
                "guid": _text_field(payload, 4),
                "owner_id": owner,
                "ping_type": ping_type,
                "ping_type_value": ping_value,
                "label": _ping_label(chain, ping_type, save_map, labels),
                "position": position,
                "color_index": color,
                # The precompiled serializer always writes visible; the
                # component initializer is the fallback for absent data.
                "visible": bool(one(payload, 2, 1)),
                "display_in_manager": bool(metadata.get("display_in_manager", True)),
                "source": obj.get("source") or "scene",
                "parent_id": obj.get("parent") or None,
                "custom_name": _ping_custom_name(chain),
            }
        )

    # Equipped signal chips: only Chip1/Chip2 equipment slots count.
    slots = equipment_slots or {}
    equipment_by_id = {o.get("id"): o for o in equipment_objects if o.get("id")}
    for slot in ("Chip1", "Chip2"):
        chip_id = slots.get(slot)
        chip = equipment_by_id.get(chip_id)
        if not chip or "Signal" not in chip.get("components", {}):
            continue
        payload = chip["components"]["Signal"]
        position = vector(one(payload, 1, b""))
        if not _finite_vector(position, 3):
            unknown += 1
            continue
        position = [float(v) for v in position]
        # Current game migration for one legacy target (Signal deserialize).
        if math.dist(position, [-129.0, -521.0, -266.0]) <= 10.0:
            position = [-368.0, -198.0, -226.0]
        key = _text_field(payload, 2)
        metadata = _ping_metadata([chip], save_map)
        color = metadata.get("default_color_index", 0)
        if not isinstance(color, int) or not 0 <= color <= 4:
            color = 0
        add(
            {
                "id": f"signal-chip:{slot}:{chip_id}",
                "guid": "",
                "owner_id": chip_id,
                "ping_type": "Signal",
                "ping_type_value": PING_TYPE_VALUES["Signal"],
                "label": _localised(save_map, key, key or "Signal"),
                "position": position,
                "color_index": color,
                "visible": bool(metadata.get("default_visible", True)),
                "display_in_manager": bool(metadata.get("display_in_manager", True)),
                "source": "equipment",
                "parent_id": None,
            }
        )

    # Active Sunbeam countdown: transient rendezvous signal.
    sunbeam_active = any(
        bool(one(obj.get("components", {}).get("StoryGoalCustomEventHandler", {}), 1, 0))
        for obj in objects.values()
    )
    if sunbeam_active:
        sunbeam = (save_map or {}).get("sunbeam") if isinstance(save_map, dict) else None
        if isinstance(sunbeam, dict) and _finite_vector(sunbeam.get("position"), 3):
            ping_type = sunbeam.get("ping_type") or "Sunbeam"
            if ping_type not in PING_TYPE_VALUES:
                ping_type = "Sunbeam"
            color = sunbeam.get("default_color_index", 0)
            if not isinstance(color, int) or not 0 <= color <= 4:
                color = 0
            label_key = sunbeam.get("label_key") or "SunbeamRendezvousLocation"
            add(
                {
                    "id": "sunbeam",
                    "guid": "",
                    "owner_id": None,
                    "ping_type": ping_type,
                    "ping_type_value": PING_TYPE_VALUES[ping_type],
                    "label": _localised(save_map, label_key, label_key),
                    "position": [float(v) for v in sunbeam["position"]],
                    "color_index": color,
                    "visible": bool(sunbeam.get("default_visible", True)),
                    "display_in_manager": bool(
                        sunbeam.get("display_in_manager", False)
                    ),
                    "source": "sunbeam",
                    "parent_id": None,
                }
            )
        else:
            unknown += 1

    if unknown:
        coverage["unresolved_signals"] = coverage.get("unresolved_signals", 0) + unknown
        if len(coverage["warnings"]) < 8:
            coverage["warnings"].append(
                f"{unknown} saved PDA signal(s) could not be identified "
                "from imported ping data and were omitted."
            )
    return signals


def _module_records(obj, objects, labels):
    """Equipped modules as {slot, tech, name} records.

    Slot identity is load-bearing: ExosuitArmLeft/Right select which
    Prawn arm footprint the map draws, including a single arm.
    """
    modules = []

    def record(slot, item_id):
        item = objects.get(item_id)
        if item is None:
            return
        meta = labels.get(item.get("class_id"), {})
        tech = meta.get("tech") or ""
        modules.append({
            "slot": slot,
            "id": item_id,
            "tech": tech,
            "name": display_name(meta),
            "state": extract_state(item),
        })

    # Seamoth/Prawn: Vehicle.serializedModuleSlots slot -> item object id.
    for slot, item_id in sorted(
        _string_dict(obj.get("components", {}).get("Vehicle", {}), 5).items()
    ):
        record(slot, item_id)
    # Cyclops: UpgradeConsole descendant, field 3 slot -> item object id.
    for node in objects.values():
        if "UpgradeConsole" not in node.get("components", {}):
            continue
        chain = _ancestor_chain(node, objects) or []
        if not any(n["id"] == obj["id"] for n in chain):
            continue
        for slot, item_id in sorted(
            _string_dict(node["components"]["UpgradeConsole"], 3).items()
        ):
            record(slot, item_id)
    return modules


def extract_structures(objects, labels, contents, names=None):
    structures = []
    cyclops_roots = _cyclops_root_ids(objects)
    for uid in sorted(objects):
        obj = objects[uid]
        kind = structure_kind(obj, labels, cyclops_roots)
        if kind is None:
            continue
        # Cyclops child nodes (helm HUD, decoy tube, upgrade console)
        # carry Cyclops components and would each qualify as their own
        # Cyclops. Only the outermost node of a kind is the structure;
        # a different-kind vehicle docked inside still counts.
        if any(
            structure_kind(node, labels, cyclops_roots) == kind
            or (kind == "Cyclops" and "SubRoot" in node.get("components", {}))
            for node in _chain_objects(obj, objects)[1:]
        ):
            continue
        transform = world_transform(obj, objects)
        if transform is None:
            continue
        meta = labels.get(obj.get("class_id"), {})
        tech = meta.get("tech") or {
            "Seamoth": "Seamoth",
            "PrawnSuit": "Exosuit",
            "Cyclops": "Cyclops",
            "Lifepod": "EscapePod",
        }[kind]
        custom = ""
        if kind in ("Seamoth", "PrawnSuit"):
            custom = _component_text(obj, "Vehicle", 2)
        elif kind == "Cyclops":
            custom = _component_text(obj, "SubRoot", 2)
        name = custom or (names or {}).get(tech) or display_name({**meta, "tech": tech})
        state = extract_state(obj)
        record = {
            "id": uid,
            "kind": kind,
            "tech": tech,
            "name": name,
            "custom_name": custom,
            "class_id": obj.get("class_id") or "",
            "position": transform["position"],
            "rotation": transform["rotation"],
            "scale": transform["scale"],
            "parent_id": obj.get("parent") or None,
            "owner_id": owner_id(obj, objects, labels, cyclops_roots),
            # Contents are emitted once, on the structure's
            # map object; duplicating the name list here
            # doubled that part of the snapshot.
            "modules": _module_records(obj, objects, labels),
        }
        # Health/energy only when the structure's own saved
        # components carry them; absence is unknown, not zero.
        if "health" in state:
            record["health"] = state["health"]
        energy = {
            key: state[key] for key in ("energy", "max_energy") if key in state
        }
        if energy:
            record["energy"] = energy
        structures.append(record)
    return structures


def read_save(folder, data_dir=None):
    """Build the UI snapshot from a slot without changing any file in it.

    Hash checks detect a game save that changes during the read; the caller can
    then retain its previous snapshot and ask the user to refresh later.
    """
    folder = Path(folder).resolve(strict=True)

    def input_paths():
        cache = folder / "CellsCache"
        return [
            folder / name
            for name in ("gameinfo.json", "scene-objects.bin", "global-objects.bin")
        ] + sorted(cache.glob("*.zip")) + sorted(cache.glob("*.bin")) + sorted(
            cache.glob("*.bin.deleted")
        )

    paths = input_paths()
    before = [(p.stat().st_size, p.stat().st_mtime_ns) for p in paths]
    if sum(size for size, _ in before) > 256 * 1024 * 1024:
        raise ValueError("Save inputs exceed supported total size")
    if any(size > LIMIT for size, _ in before):
        raise ValueError("Save input exceeds supported size")

    def bounded_read(path):
        with path.open("rb") as stream:
            data = stream.read(LIMIT + 1)
        if len(data) > LIMIT:
            raise ValueError("Save input exceeds supported size")
        return data

    inputs = [bounded_read(p) for p in paths]
    # Scene/global records are read raw in current saves; accept
    # a CMP-wrapped copy of either instead of failing on it.
    scene_data = unpack_cell(inputs[1])
    global_data = unpack_cell(inputs[2])
    info = json.loads(inputs[0].decode("utf-8-sig"))
    if not isinstance(info, dict):
        raise ValueError("Invalid gameinfo document")
    if info.get("corrupted"):
        raise ValueError("The game marks this save as corrupted")
    if info.get("isFallback"):
        raise ValueError(
            "Damaged save: the game could not read its gameinfo"
        )
    proto = info.get("protoBufVersion")
    if proto != 13:
        if isinstance(proto, int) and proto > 13:
            raise ValueError(
                "Save is from a newer game version "
                f"(protobuf {proto}, Atlas reads 13)"
            )
        raise ValueError(
            "Unsupported save format: "
            f"protobuf {proto!r}, Atlas reads 13 for Subnautica"
        )
    version = info.get("version")
    if isinstance(version, int) and version > 2:
        raise ValueError(
            "Save is from a newer game version "
            f"(gameinfo version {version}, Atlas reads 2)"
        )
    raw, end = message(scene_data, 0)
    if end != len(scene_data):
        raise ValueError("Unexpected trailing scene data")
    dataset = fields(raw)
    if one(dataset, 1, 0) != 1:
        raise ValueError("Unsupported scene dataset version")
    header, _ = message(global_data, 0)
    if one(fields(header), 1) != 1369164567:
        raise ValueError("Invalid global object stream signature")
    objects = tree(global_data)
    for pair in dataset.get(2, []):
        scene = fields(one(fields(pair), 2))
        if one(scene, 1, 0) not in (1, 2):
            raise ValueError("Unsupported saved scene version")
        objects.extend(tree(one(scene, 3), single=not one(scene, 4, False)))
    player = next((o for o in objects if "Player" in o["components"]), None)
    if not player:
        raise ValueError("No player record in this save")
    components = player["components"]
    saved = components["Player"]
    if one(saved, 1, 0) != 5:
        raise ValueError("Unsupported player save version")

    def dictionary(key):
        # Dictionary keys are unique in the game; a repeated key in
        # the file must not inflate discovered counts.
        return sorted(
            {
                text(fields(pair, allow_nonfinite=True), 1)
                for pair in saved.get(key, [])
            }
        )

    coverage = {
        "records_read": 0,
        "skipped_records": 0,
        "duplicate_records": 0,
        "unresolved_positions": 0,
        "warnings": [],
        "cells_cache_missing_batch_columns": missing_cells_cache_batch_columns(
            folder
        ),
    }
    labels = metadata_labels(data_dir, coverage["warnings"])
    cached = cached_objects(folder, coverage)
    # Scene/global records win if the same entity appears in an inactive cache.
    # Merge sources before resolving parent chains; a container and its contents may be in different streams.
    # A duplicate inside the scene/global streams themselves is not
    # that overlap: one of the two records is being dropped, so the
    # read is partial even though a record with that id survives.
    object_index = {}
    for obj in objects:
        if not obj["id"]:
            continue
        if obj["id"] in object_index:
            coverage["duplicate_records"] += 1
            if len(coverage["warnings"]) < 8:
                coverage["warnings"].append(
                    f"Duplicate saved object id {obj['id']}; "
                    "later record ignored."
                )
        else:
            object_index[obj["id"]] = obj
    cached_ids = set()
    for obj in cached:
        if not obj["id"]:
            continue
        if obj["id"] in cached_ids:
            coverage["duplicate_records"] += 1
            if len(coverage["warnings"]) < 8:
                coverage["warnings"].append(
                    f"Duplicate cached object id {obj['id']}; "
                    "later record ignored."
                )
            continue
        cached_ids.add(obj["id"])
        object_index.setdefault(obj["id"], obj)
    kinds = {uid: object_kind(obj, labels) for uid, obj in object_index.items()}
    contents, stored = inventory_ownership(object_index, kinds, labels)
    result = {
        "snapshot_version": 4,
        "folder": str(folder),
        "game_info": info,
        "encyclopedia": dictionary(8),
        "pda_log": dictionary(7),
        "known_tech": numbers(saved.get(5, [])),
        "analyzed_tech": numbers(saved.get(13, [])),
        "completed_goals": [],
        "pending_radio": [],
        "scheduled": [],
        "locations": [],
        "condition": {},
        "map_objects": [],
        "structures": [],
        "signals": [],
        "slots": [],
        "coverage": coverage,
        "inventories": {},
    }
    inventory = components.get("Inventory", {})
    player_items = []
    equipment_objects = []
    pending_objects = []
    equipment_slots = _string_dict(inventory, 5)
    for key, label in ((2, "Player"), (4, "Equipment"), (7, "Pending")):
        raw_inventory = one(inventory, key, b"")
        if raw_inventory:
            children = tree(raw_inventory)
            if label == "Player":
                player_items = children
            if label == "Equipment":
                equipment_objects = children
            if label == "Pending":
                pending_objects = children
            names = [
display_name(labels.get(obj["class_id"], {}))
                for obj in children
                if "Pickupable" in obj["components"]
            ]
            if names:
                result["inventories"][label] = names
    equipment_by_id = {o.get("id"): o for o in equipment_objects if o.get("id")}
    result["equipment"] = [
        {
            "slot": slot,
            "id": item_id,
            "tech": labels.get(
                equipment_by_id[item_id]["class_id"], {}
            ).get("tech", ""),
            "name": display_name(
                labels.get(equipment_by_id[item_id]["class_id"], {})
            ),
            "class_id": equipment_by_id[item_id].get("class_id") or "",
            "state": extract_state(equipment_by_id[item_id]),
        }
        for slot, item_id in sorted(equipment_slots.items())
        if item_id in equipment_by_id
    ]
    result["inventory_items"] = inventory_ledger(
        object_index, kinds, labels, player_items
    )
    result["inspect_items"] = extract_inspect_items(
        object_index,
        labels,
        kinds,
        stored,
        [
            ("player", player_items),
            ("equipment", equipment_objects),
            ("pending", pending_objects),
        ],
        player.get("id"),
    )
    blueprint_names = _blueprint_names(data_dir)
    result["containers"] = extract_containers(
        object_index, labels, result["inspect_items"], blueprint_names
    )
    result["host_equipment"] = extract_host_equipment(object_index, labels)
    # The app embeds this helper before the reader; standalone use imports it.
    # A standalone isolated reader without tools still produces a usable snapshot.
    base_decoder = globals().get("extract_base_plans")
    if base_decoder is None:
        try:
            from save_base_plans import extract_base_plans as base_decoder
        except ModuleNotFoundError:
            base_decoder = None
    result["base_plans"] = base_decoder(object_index, labels) if base_decoder else []
    result["base_plans_available"] = base_decoder is not None
    # A base the decoder could not fully reconstruct is a partial
    # read even when every other record parsed: its warnings must
    # reach coverage instead of only the planner import dialog.
    incomplete_bases = [
        plan
        for plan in result["base_plans"]
        if plan.get("plan") is None
        or plan.get("unsupported_count")
        or plan.get("warnings")
    ]
    if incomplete_bases:
        coverage["warnings"].append(
            f"{len(incomplete_bases)} saved base(s) could not be fully "
            "reconstructed; see Base Planning import warnings."
        )
    save_map = _imported_json(data_dir, "save-floorplans.json") or {}
    if not isinstance(save_map, dict):
        save_map = {}
    result["structures"] = extract_structures(
        object_index, labels, contents, blueprint_names
    )
    result["signals"] = extract_signals(
        object_index,
        labels,
        stored,
        save_map,
        coverage,
        equipment_objects,
        equipment_slots,
    )
    for component, condition_fields in [
        ("LiveMixin", {1: "Health"}),
        ("Survival", {2: "Food", 3: "Water"}),
        ("Oxygen", {1: "Oxygen"}),
    ]:
        for key, label in condition_fields.items():
            if key in components.get(component, {}):
                value = finite_value(one(components[component], key))
                if value is not None:
                    result["condition"][label] = value
    player_transform = world_transform(player, object_index) or {}
    result["player"] = {
        "id": player.get("id"),
        "position": player_transform.get("position"),
        "rotation": player_transform.get("rotation"),
        "condition": dict(result["condition"]),
    }
    cyclops_roots = _cyclops_root_ids(object_index)
    for uid, obj in object_index.items():
        comp = obj["components"]
        for name, payload in comp.items():
            if name.endswith("StoryGoalManager"):
                # Union across managers: a second manager record
                # (scene plus cache, or a stale duplicate) must not
                # erase goals the first one proved complete.
                result["completed_goals"] = sorted(
                    set(result["completed_goals"])
                    | {v.decode() for v in payload.get(2, [])}
                )
                for value in payload.get(4, []):
                    goal = value.decode()
                    if goal not in result["pending_radio"]:
                        result["pending_radio"].append(goal)
            elif name.endswith("StoryGoalScheduler"):
                for value in payload.get(2, []):
                    goal = fields(value, allow_nonfinite=True)
                    entry = {
                        "goal": text(goal, 3),
                        "time": finite_value(one(goal, 2)),
                        "type": one(goal, 4, 0),
                    }
                    if entry not in result["scheduled"]:
                        result["scheduled"].append(entry)
            elif name == "DayNightCycle":
                world_time = finite_value(
                    one(payload, 3), finite_value(one(payload, 2))
                )
                if world_time is not None:
                    result["world_time"] = world_time
        position = world_position(obj, object_index)
        if position is None:
            if obj["class_id"] or kinds[uid]:
                coverage["unresolved_positions"] += 1
            continue
        kind = kinds[uid]
        if kind in ("Player", "Lifepod"):
            result["locations"].append({"name": kind, "position": position})
        if "LeakingRadiation" in comp:
            leak = comp["LeakingRadiation"]
            result["radiation"] = {
                "position": position,
                "current_radius": finite_value(one(leak, 2, 0), 0),
                "fixed": bool(one(leak, 3, 0)),
            }
        # Both slot components spawn from Start(), so an inactive
        # hierarchy or disabled component never spawns.
        slot_active = _is_active_in_hierarchy(obj, object_index)
        enabled = obj.get("component_enabled", {})
        if slot_active and enabled.get("EntitySlotsPlaceholder", True) \
                and "EntitySlotsPlaceholder" in comp:
            # EntitySlotData: field 2 biomeType, field 3 allowedTypes
            # flags (Small 1, Medium 2, Large 4, Tall 8, Creature 16),
            # field 4 density, field 5 localPosition.
            for index, raw_slot in enumerate(comp["EntitySlotsPlaceholder"].get(2, [])):
                slot = fields(raw_slot, allow_nonfinite=True)
                slot_pos = transform_point(obj, vector(one(slot, 5, b"")), object_index)
                if slot_pos is not None:
                    mask = one(slot, 3, 0)
                    result["slots"].append(
                        {
                            "id": f"{uid}:{index}",
                            "position": slot_pos,
                            "allowed_types": [
                                name
                                for bit, name in enumerate(SLOT_TYPE_NAMES)
                                if isinstance(mask, int) and mask & (1 << bit)
                            ],
                            "biome": one(slot, 2, 0),
                            "density": finite_value(one(slot, 4, 1), 0),
                        }
                    )
        if slot_active and enabled.get("EntitySlot", True) and "EntitySlot" in comp:
            # EntitySlot: field 2 allowedTypes list of Type ordinals,
            # field 4 biomeType, field 7 density.
            slot = comp["EntitySlot"]
            result["slots"].append(
                {
                    "id": uid,
                    "position": position,
                    "allowed_types": [
                        SLOT_TYPE_NAMES[value]
                        for value in numbers(slot.get(2, []))
                        if isinstance(value, int) and 0 <= value < len(SLOT_TYPE_NAMES)
                    ],
                    "biome": one(slot, 4, 0),
                    "density": finite_value(one(slot, 7, 1), 0),
                }
            )
        if uid in stored or "PlayerTimeCapsule" in comp:
            continue
        if (obj.get("source") == "cache" and obj["class_id"]) or kind:
            meta = labels.get(obj["class_id"], {})
            host_tech = host_name = ""
            if _waterpark_component(obj) or any(
                component in comp for component in HOST_COMPONENT_TECHS
            ) or _has_host_ancestor(obj, object_index):
                host_tech, host_name, _planter = _host_tech_name(
                    obj, object_index, labels, blueprint_names
                )
            name = host_name or display_name(meta, kind or "Unknown object")
            own_inventory = contents.get(uid, [])
            has_container = any(
                c in comp for c in ("StorageContainer", "ItemsContainer")
            )
            inventory_status = (
                "available"
                if own_inventory or (has_container and not coverage["skipped_records"])
                else "unknown"
            )
            transform = world_transform(obj, object_index) or {}
            # Omit default/empty fields: a large save emits
            # hundreds of thousands of these records, and the
            # snapshot is retained as a parsed JSON value, so
            # every repeated key costs real memory. Consumers
            # treat absence as the default. Only the
            # constructable markers are read from components.
            record = {
                "id": uid,
                "class_id": obj["class_id"],
                "name": name,
                "category": "Loaded Slots"
                if obj.get("source") == "cache"
                else kind,
                "position": position,
            }
            if kind:
                record["object_kind"] = kind
            if own_inventory:
                record["inventory"] = own_inventory
            if inventory_status != "available":
                record["inventory_status"] = inventory_status
            if obj.get("parent"):
                record["parent_id"] = obj["parent"]
            if host_tech or meta.get("tech"):
                record["tech"] = host_tech or meta["tech"]
            if meta.get("prefab"):
                record["prefab"] = meta["prefab"]
            if transform.get("rotation") is not None:
                record["rotation"] = transform["rotation"]
            if transform.get("scale") is not None:
                record["scale"] = transform["scale"]
            if not _is_active_in_hierarchy(obj, object_index):
                record["active"] = False
            owner = owner_id(obj, object_index, labels, cyclops_roots)
            if owner:
                record["owner_id"] = owner
            if _attached(obj):
                record["attached"] = True
            constructable = [
                name
                for name in ("Constructable", "ConstructableBase")
                if name in comp
            ]
            if constructable:
                record["components"] = constructable
            # Only when present: most map objects have neither,
            # and this list can hold hundreds of thousands.
            custom = custom_name(obj)
            if custom:
                record["custom_name"] = custom
            state = extract_state(obj)
            if state:
                record["state"] = state
            result["map_objects"].append(record)
    if (
        data_dir
        and (Path(data_dir) / "aurora-hazards.json").is_file()
        and result.get("radiation")
    ):
        hazards = json.loads(
            (Path(data_dir) / "aurora-hazards.json").read_text(encoding="utf-8-sig")
        )
        result["radiation"]["position"] = hazards.get("radiation", {}).get(
            "center_xyz", result["radiation"]["position"]
        )
    # Partial means anything the reader could not prove: skipped or
    # unresolved records, any recorded warning, missing CellsCache
    # batch columns, or base plans that could not be decoded.  A
    # clean-looking count must not hide those gaps.
    coverage["partial"] = bool(
        coverage["skipped_records"]
        or coverage.get("duplicate_records")
        or coverage["unresolved_positions"]
        or coverage["warnings"]
        or coverage.get("cells_cache_missing_batch_columns")
        or not result.get("base_plans_available", True)
    )
    if len(result["map_objects"]) + len(result["slots"]) > 600000:
        raise ValueError("Save has too many saved objects for Atlas")
    if coverage["partial"]:
        for marker in result["map_objects"]:
            if "inventory_status" not in marker:
                marker["inventory_status"] = (
                    "partial" if marker.get("inventory") else "unknown"
                )
    scanner = fields(one(saved, 9, b""), allow_nonfinite=True)
    result["scanned_tech"] = numbers(scanner.get(4, []))
    result["partial_scans"] = [
        {
            "tech": finite_value(one(f, 1)),
            "progress": finite_value(one(f, 2, 0)),
            "unlocked": finite_value(one(f, 3, 0)),
        }
        for f in (fields(value, allow_nonfinite=True) for value in scanner.get(3, []))
    ]
    result.update(save_labels(data_dir, result, labels))
    after = [(p.stat().st_size, p.stat().st_mtime_ns) for p in paths]
    current_paths = input_paths()
    if (
        paths != current_paths
        or before != after
        or any(
            hashlib.sha256(bounded_read(p)).digest() != hashlib.sha256(content).digest()
            for p, content in zip(paths, inputs)
        )
    ):
        raise ValueError(
            "Save changed while reading; refresh after the game finishes saving"
        )
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--save", required=True)
    parser.add_argument("--data")
    args = parser.parse_args()
    try:
        print(json.dumps(read_save(args.save, args.data), allow_nan=False))
    except (
        ValueError,
        OSError,
        TypeError,
        KeyError,
        UnicodeError,
        struct.error,
        zipfile.BadZipFile,
        zlib.error,
    ) as error:
        parser.exit(1, f"Cannot read save: {error}\n")
