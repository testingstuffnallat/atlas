#!/usr/bin/env python3
"""Extract vehicle/Lifepod floor plans and PDA ping metadata from the game.

Geometry is the authored renderer geometry of the exact Seamoth and
Exosuit prefabs (resolved by TechType through EntTechData and
prefabs.db) and of the Cyclops and escapepod Addressables scenes
(resolved by their unique SubRoot/EscapePod components), projected
top-down. PrefabPlaceholder and proven AddressablesPrefabSpawn
children are expanded at their authored transforms. Nothing is
drawn from invented shapes: a missing or ambiguous required prefab,
ping node or localisation key fails the section.

Ping ``origin`` is the local offset in PingInstance object space:
the authored origin transform expressed relative to the
PingInstance's own GameObject, so the save reader transforms it
through the saved ancestor chain of the ping object itself.
"""

import argparse
import base64
import hashlib
import json
import math
import re
import struct
from pathlib import Path

import numpy as np

from addressables_catalog import Reader, load_game
from bundle_index import bundle_index
from dump_parse import jsonc
from extract_encyclopedia_prefabs import (
    build_model,
    database,
    dependency_index,
    index,
    json_file,
    matrix,
    prefab_dependencies,
    prefab_map,
    source_links,
)
from fs_utils import ensure_dir
from model_bundle_cache import BundleCache, shared_model_cache
from game_layout import bundle_dir

PING_OWNER_COMPONENTS = (
    "EscapePod", "SeaMoth", "Exosuit", "Rocket", "Beacon",
    "SignalPing", "MapRoomCamera",
)
# PingType.Base exists in Subnautica but no scanned structure
# prefab carries it; collect its metadata if a future prefab
# does, without failing the import when none does. The save
# reader falls back to the Base owner component meanwhile.
OPTIONAL_PING_OWNER_COMPONENTS = ("Base",)
INTERIOR_COMPONENTS = {
    "Fabricator", "StorageContainer", "MedicalCabinet", "Radio",
    "BatteryCharger", "PowerCellCharger", "UpgradeConsole",
    "BaseUpgradeConsole", "CyclopsLocker", "Bed", "Bench", "Planter",
    "Aquarium", "CoffeeVendingMachine", "PictureFrame", "GenericSign",
    "Sign", "PilotingChair", "SeamothStorageContainer",
}
# PrefabSpawnBase.SpawnType: OnStart, Intermittent, OnAwake,
# OnNewBorn, Manual. Manual spawns are expanded only where a proven
# owner field references them (EscapePod radio/module spawners).
AUTO_SPAWN_TYPES = {0, 2, 3}
MANUAL_SPAWN_TYPE = 4


def parse_enum(path, name):
    text = Path(path).read_text(encoding="utf-8-sig")
    match = re.search(r"\benum\s+" + re.escape(name) + r"\b[^{]*\{(.*?)\n\}", text, re.S)
    if not match:
        raise ValueError(f"Enum {name} missing from {path}")
    result = {}
    value = 0
    for token in match[1].split(","):
        found = re.search(r"(\w+)\s*(?:=\s*(-?\d+))?\s*$", token.strip())
        if not found:
            continue
        if found[2] is not None:
            value = int(found[2])
        result[found[1]] = value
        value += 1
    if not result:
        raise ValueError(f"Enum {name} is empty in {path}")
    return result


def _scalar_value(raw):
    raw = raw.strip()
    if raw in ("True", "False"):
        return raw == "True"
    if raw.startswith('"'):
        try:
            return json.loads(raw)
        except ValueError:
            return raw.strip('"')
    try:
        return int(raw)
    except ValueError:
        pass
    try:
        value = float(raw.rstrip("f"))
        return value if math.isfinite(value) else None
    except ValueError:
        return raw


def component_scalar(component, field):
    document = component.get("json")
    if isinstance(document, dict) and field in document:
        return document[field]
    match = re.search(
        r"^[ \t]*(?:[\w`]+ )?" + re.escape(field) + r" = (.+)$",
        component.get("text") or "",
        re.M,
    )
    return _scalar_value(match[1]) if match else None


def component_pointer(component, field):
    document = component.get("json")
    if isinstance(document, dict):
        value = document.get(field)
        if isinstance(value, dict) and "m_PathID" in value:
            return {"file_id": int(value.get("m_FileID", 0)),
                    "path_id": int(value["m_PathID"])}
    match = re.search(
        r"PPtr<[^>]+>\s+" + re.escape(field) +
        r"\b[^\n]*\n(?:[ \t]*int m_FileID = (-?\d+)\n)?[ \t]*SInt64 m_PathID = (-?\d+)",
        component.get("text") or "",
    )
    if not match:
        return None
    return {"file_id": int(match[1] or 0), "path_id": int(match[2])}


def component_vector(component, field):
    document = component.get("json")
    if isinstance(document, dict) and isinstance(document.get(field), dict):
        value = document[field]
        return [float(value.get(axis, value.get(axis.lower(), 0.0)))
                for axis in "XYZ"]
    match = re.search(
        re.escape(field) +
        r"\b[^\n]*\n[ \t]*float x = ([-+0-9.eE]+)\n[ \t]*float y = ([-+0-9.eE]+)\n[ \t]*float z = ([-+0-9.eE]+)",
        component.get("text") or "",
    )
    return [float(match[i]) for i in (1, 2, 3)] if match else None


def _field_block(text, field):
    lines = (text or "").splitlines()
    for start, line in enumerate(lines):
        if re.search(r"\b" + re.escape(field) + r"\b", line) and "=" not in line:
            indent = len(line) - len(line.lstrip(" \t"))
            block = [line]
            for following in lines[start + 1:]:
                if following.strip():
                    following_indent = len(following) - len(following.lstrip(" \t"))
                    if following_indent <= indent:
                        break
                block.append(following)
            return "\n".join(block)
    return ""


def component_asset_reference(component, field):
    document = component.get("json")
    if isinstance(document, dict) and isinstance(document.get(field), dict):
        value = document[field]
        guid = value.get("m_AssetGUID") or value.get("assetGUID")
        if guid:
            return {"guid": str(guid),
                    "sub_object": value.get("m_SubObjectName") or None}
    block = _field_block(component.get("text"), field)
    guid = re.search(r'm_AssetGUID = "([^"]+)"', block)
    if not guid:
        return None
    sub = re.search(r'm_SubObjectName = "([^"]*)"', block)
    return {"guid": guid[1], "sub_object": sub[1] if sub and sub[1] else None}


def component_pointer_array(component, field):
    document = component.get("json")
    if isinstance(document, dict) and isinstance(document.get(field), list):
        return [
            {"file_id": int(item.get("m_FileID", 0)),
             "path_id": int(item["m_PathID"])}
            for item in document[field]
            if isinstance(item, dict) and "m_PathID" in item
        ]
    block = _field_block(component.get("text"), field)
    return [
        {"file_id": int(file_id or 0), "path_id": int(path_id)}
        for file_id, path_id in re.findall(
            r"PPtr<[^>]+>[^\n]*\n(?:[ \t]*int m_FileID = (-?\d+)\n)?[ \t]*SInt64 m_PathID = (-?\d+)",
            block,
        )
    ]


def trs_matrix(position, rotation, scale):
    return np.asarray(
        matrix(
            dict(zip("XYZ", position)),
            dict(zip("XYZW", rotation)),
            dict(zip("XYZ", scale)),
        ),
        dtype=np.float64,
    )


def decompose(transform):
    position = [round(float(value), 6) for value in transform[:3, 3]]
    linear = transform[:3, :3]
    # Polar decomposition: nearest rotation, scale/mirror removed.
    u, _singular, vt = np.linalg.svd(linear)
    rotation = u @ vt
    if np.linalg.det(rotation) < 0:
        u = u.copy()
        u[:, -1] *= -1
        rotation = u @ vt
    trace = float(np.trace(rotation))
    if trace > 0:
        s = math.sqrt(trace + 1.0) * 2
        quat = [
            (rotation[2, 1] - rotation[1, 2]) / s,
            (rotation[0, 2] - rotation[2, 0]) / s,
            (rotation[1, 0] - rotation[0, 1]) / s,
            0.25 * s,
        ]
    else:
        axis = int(np.argmax(np.diag(rotation)))
        if axis == 0:
            s = math.sqrt(1.0 + rotation[0, 0] - rotation[1, 1] - rotation[2, 2]) * 2
            quat = [0.25 * s, (rotation[0, 1] + rotation[1, 0]) / s,
                    (rotation[0, 2] + rotation[2, 0]) / s,
                    (rotation[2, 1] - rotation[1, 2]) / s]
        elif axis == 1:
            s = math.sqrt(1.0 + rotation[1, 1] - rotation[0, 0] - rotation[2, 2]) * 2
            quat = [(rotation[0, 1] + rotation[1, 0]) / s, 0.25 * s,
                    (rotation[1, 2] + rotation[2, 1]) / s,
                    (rotation[0, 2] - rotation[2, 0]) / s]
        else:
            s = math.sqrt(1.0 + rotation[2, 2] - rotation[0, 0] - rotation[1, 1]) * 2
            quat = [(rotation[0, 2] + rotation[2, 0]) / s,
                    (rotation[1, 2] + rotation[2, 1]) / s, 0.25 * s,
                    (rotation[1, 0] - rotation[0, 1]) / s]
    norm = math.sqrt(sum(value * value for value in quat)) or 1.0
    return position, [round(float(value / norm), 6) for value in quat]


def _ring(coords):
    points = []
    for x, z in coords:
        point = [round(float(x), 3), round(float(z), 3)]
        if not all(math.isfinite(value) for value in point):
            return []
        if not points or math.dist(point, points[-1]) > 0.005:
            points.append(point)
    if len(points) > 1 and math.dist(points[0], points[-1]) <= 0.005:
        points.pop()
    return points if len(points) >= 3 else []


def polygons_from_triangles(triangles):
    """Top-down union of actual triangles: (polygons, holes)."""
    if triangles is None or len(triangles) == 0:
        return [], []
    from shapely import Polygon, union_all
    from shapely.geometry import MultiPolygon

    shapes = []
    xz = np.asarray(triangles, dtype=np.float64)[:, :, [0, 2]]
    area2 = np.abs(
        (xz[:, 1, 0] - xz[:, 0, 0]) * (xz[:, 2, 1] - xz[:, 0, 1])
        - (xz[:, 1, 1] - xz[:, 0, 1]) * (xz[:, 2, 0] - xz[:, 0, 0])
    )
    for triangle in xz[np.isfinite(xz).all(axis=(1, 2)) & (area2 > 1e-7)]:
        shapes.append(Polygon(triangle))
    if not shapes:
        return [], []
    shape = union_all(shapes)
    if not shape.is_valid:
        shape = shape.buffer(0)
    shape = shape.simplify(0.025, preserve_topology=True)
    if not shape.is_valid:
        shape = shape.buffer(0)
    parts = (
        list(shape.geoms) if isinstance(shape, MultiPolygon)
        else [shape] if shape.geom_type == "Polygon"
        else [geom for geom in getattr(shape, "geoms", [])
              if geom.geom_type == "Polygon"]
    )
    records = []
    for part in parts:
        if part.is_empty or not part.is_valid or part.area <= 0:
            continue
        exterior = _ring(part.exterior.coords)
        if not exterior:
            continue
        holes = [
            ring for ring in (_ring(hole.coords) for hole in part.interiors)
            if ring
        ]
        records.append((part.area, exterior, holes))
    if not records:
        return [], []
    largest = max(record[0] for record in records)
    records = [
        record for record in records
        if record[0] == largest or record[0] >= 0.02
    ]
    records.sort(key=lambda record: (-record[0], record[1][0]))
    return [record[1] for record in records], [
        hole for record in records for hole in record[2]
    ]


def clip_triangles_y(triangles, y_min, y_max):
    """Triangle portions inside a Y range, for Cyclops decks."""
    result = []
    for triangle in np.asarray(triangles, dtype=np.float64):
        polygon = [point.copy() for point in triangle]
        for keep_above, bound in ((True, y_min), (False, y_max)):
            clipped = []
            for current, following in zip(polygon, polygon[1:] + polygon[:1]):
                current_in = current[1] >= bound if keep_above else current[1] <= bound
                following_in = following[1] >= bound if keep_above else following[1] <= bound
                if current_in:
                    clipped.append(current)
                if current_in != following_in:
                    fraction = (bound - current[1]) / (following[1] - current[1])
                    clipped.append(current + (following - current) * fraction)
            polygon = clipped
            if not polygon:
                break
        for i in range(1, len(polygon) - 1):
            result.append([polygon[0], polygon[i], polygon[i + 1]])
    return np.asarray(result, dtype=np.float64).reshape(-1, 3, 3)


class View:
    """One BundleCache view: hierarchy, components and colliders."""

    def __init__(self, folder, links, refs=None):
        self.folder = Path(folder)
        self.links = links or {}
        # Raw external references per bundle basename, including
        # bundles outside this view (scene signal prefabs).
        self.refs = refs or {}
        self.rows = index(self.folder)
        self.primary = None
        marker = self.folder / "primary-source"
        if marker.is_file():
            self.primary = marker.read_text(encoding="utf-8-sig").strip() or None
        self.game_objects = {}
        self.transforms = {}
        self.go_transform = {}
        self.transform_go_by_key = {}
        self.components = []
        self.components_by_go = {}
        self.colliders_by_go = {}
        for ident, name, kind, source, path in self.rows:
            if not path or not Path(path).is_file():
                continue
            key = (source, ident)
            if kind == "GameObject":
                try:
                    self.game_objects[key] = json_file(path)
                except (ValueError, OSError):
                    self.game_objects[key] = {"m_Name": name or ""}
            elif kind in ("Transform", "RectTransform"):
                try:
                    document = json_file(path)
                except (ValueError, OSError):
                    continue
                go = self.owner_go(source, document)
                if go is None:
                    # Stripped/external records in a dependency view can
                    # lack the owner pointer; they are not hierarchy nodes
                    # this extractor can place, so do not crash indexing.
                    continue
                self.transforms[key] = document
                self.go_transform[go] = key
                self.transform_go_by_key[key] = go
            elif kind == "MonoBehaviour":
                text = Path(path).read_text(errors="replace", encoding="utf-8-sig")
                document = None
                if text.lstrip().startswith("{"):
                    try:
                        document = json.loads(text)
                    except ValueError:
                        document = None
                go_pointer = None
                if isinstance(document, dict) and isinstance(
                    document.get("m_GameObject"), dict
                ):
                    go_pointer = document["m_GameObject"].get("m_PathID")
                if go_pointer is None:
                    match = re.search(
                        r"PPtr<GameObject>\s+m_GameObject\s+int\s+m_FileID\s*=\s*0\s+"
                        r"SInt64\s+m_PathID\s*=\s*(-?\d+)",
                        text,
                    )
                    go_pointer = int(match[1]) if match else None
                if go_pointer is None:
                    continue
                component = {
                    "name": name, "source": source, "ident": ident,
                    "go": (source, int(go_pointer)), "path": Path(path),
                    "text": text, "json": document,
                }
                self.components.append(component)
                self.components_by_go.setdefault(component["go"], []).append(component)
            elif kind in ("BoxCollider", "SphereCollider", "CapsuleCollider",
                          "MeshCollider"):
                try:
                    document = json_file(path)
                except (ValueError, OSError):
                    continue
                go = self.owner_go(source, document)
                if go is None:
                    continue
                self.colliders_by_go.setdefault(go, []).append(
                    {"kind": kind, "document": document}
                )

        self._load_physics_colliders()

    def _load_physics_colliders(self):
        """Native collider records from SchemaProbe physics state.

        AssetStudio dumps BoxColliders as stubs (PathID/type only), so
        the real Cyclops room triggers have no owner or bounds in the
        dump. Physics state carries the version-checked native fields.
        """
        path = self.folder / "physics-state.json"
        if not path.is_file():
            return
        try:
            states = json.loads(path.read_text(encoding="utf-8-sig"))
        except (ValueError, OSError):
            return
        if not isinstance(states, dict):
            return
        for source, records in states.items():
            if not isinstance(records, dict):
                continue
            for record in records.values():
                if not isinstance(record, dict):
                    continue
                if record.get("kind") != "BoxCollider":
                    continue
                if not record.get("supported"):
                    continue
                try:
                    go = (source, int(record["game_object"]))
                    center = [float(v) for v in record["center"]]
                    size = [float(v) for v in record["size"]]
                except (KeyError, TypeError, ValueError):
                    continue
                if len(center) != 3 or len(size) != 3:
                    continue
                document = {
                    "m_IsTrigger": bool(record.get("trigger")),
                    "m_Center": dict(zip("XYZ", center)),
                    "m_Size": dict(zip("XYZ", size)),
                }
                existing = self.colliders_by_go.setdefault(go, [])
                if not any(
                    item["kind"] == "BoxCollider"
                    and item["document"] == document
                    for item in existing
                ):
                    existing.append(
                        {"kind": "BoxCollider", "document": document}
                    )

    @staticmethod
    def owner_go(source, document):
        if not isinstance(document, dict):
            return None
        pointer = document.get("m_GameObject")
        if not isinstance(pointer, dict):
            return None
        try:
            path_id = int(pointer.get("m_PathID") or 0)
        except (TypeError, ValueError):
            return None
        return (source, path_id) if path_id else None

    def name(self, go):
        document = self.game_objects.get(go) or {}
        return document.get("m_Name") or ""

    def active(self, go):
        document = self.game_objects.get(go) or {}
        return document.get("m_IsActive", True) is not False

    def parent_go(self, go):
        transform_key = self.go_transform.get(go)
        if transform_key is None:
            return None
        father = self.transforms[transform_key].get("m_Father") or {}
        if not isinstance(father, dict):
            return None
        try:
            father_id = int(father.get("m_PathID") or 0)
        except (TypeError, ValueError):
            return None
        if not father_id:
            return None
        return self.transform_go_by_key.get((go[0], father_id))

    def ancestors(self, go, root=None):
        result = []
        seen = set()
        current = go
        while current is not None and current not in seen:
            result.append(current)
            if root is not None and current == root:
                break
            seen.add(current)
            current = self.parent_go(current)
        return result

    def descendants(self, root):
        result = []
        seen = set()
        stack = [root]
        while stack:
            go = stack.pop()
            if go in seen:
                continue
            seen.add(go)
            result.append(go)
            transform_key = self.go_transform.get(go)
            if transform_key is None:
                continue
            for child in self.transforms[transform_key].get("m_Children") or []:
                if not isinstance(child, dict):
                    continue
                try:
                    child_id = int(child.get("m_PathID") or 0)
                except (TypeError, ValueError):
                    continue
                child_go = self.transform_go_by_key.get((go[0], child_id))
                if child_go is not None:
                    stack.append(child_go)
        return result

    def local_matrix(self, go):
        transform_key = self.go_transform.get(go)
        if transform_key is None:
            return np.eye(4)
        document = self.transforms[transform_key]
        def vector(field, default):
            value = document.get(field) or {}
            return [float(value.get(axis, value.get(axis.lower(), default[i])))
                    for i, axis in enumerate("XYZ")]
        rotation = document.get("m_LocalRotation") or {}
        return trs_matrix(
            vector("m_LocalPosition", (0, 0, 0)),
            [float(rotation.get(axis, rotation.get(axis.lower(), 1.0 if axis == "W" else 0.0)))
             for axis in "XYZW"],
            vector("m_LocalScale", (1, 1, 1)),
        )

    def matrix_relative(self, go, root):
        chain = self.ancestors(go, root)
        if not chain or chain[-1] != root:
            return None
        result = np.eye(4)
        for node in reversed(chain[:-1]):
            result = result @ self.local_matrix(node)
        return result

    def node_path(self, go, root):
        chain = self.ancestors(go, root)
        if not chain or chain[-1] != root:
            return self.name(go)
        names = [self.name(node) for node in reversed(chain[:-1])]
        return "/".join(names) if names else self.name(root)

    def components_named(self, name, root=None):
        allowed = set(self.descendants(root)) if root is not None else None
        return [
            component for component in self.components
            if component["name"] == name
            and (allowed is None or component["go"] in allowed)
        ]

    def class_id(self, go):
        for component in self.components_by_go.get(go, []):
            if component["name"] == "PrefabIdentifier":
                value = component_scalar(component, "classId")
                if value:
                    return str(value)
        return None

    def resolve_pointer(self, component, pointer):
        if not pointer or not pointer.get("path_id"):
            return None
        if pointer["file_id"] == 0:
            return (component["source"], pointer["path_id"])
        source = self.links.get((component["source"], pointer["file_id"]))
        if source:
            return (source, pointer["path_id"])
        externals = self.refs.get(Path(str(component["source"])).name, [])
        index = pointer["file_id"] - 1
        if 0 <= index < len(externals):
            return (externals[index], pointer["path_id"])
        return None

    def transform_go(self, component, pointer):
        target = self.resolve_pointer(component, pointer)
        if target is None:
            return None
        owner = self.transform_go_by_key.get(target)
        if owner is not None:
            return owner
        return target if target in self.game_objects else None


class Extractor:
    def __init__(self, args):
        self.args = args
        self.game = args.game
        self.work = args.work
        ensure_dir(self.work, parents=True, exist_ok=True)
        self.catalog = load_game(self.game)
        self.prepared_catalog = dependency_index(self.catalog)
        self.prefabs = database(
            self.game / "StreamingAssets/SNUnmanagedData/prefabs.db"
        )
        self.tech_enum = parse_enum(args.evidence / "TechType.cs", "TechType")
        self.tech_by_value = {value: name for name, value in self.tech_enum.items()}
        self.ping_enum = parse_enum(args.evidence / "PingType.cs", "PingType")
        self.ping_by_value = {value: name for name, value in self.ping_enum.items()}
        self.room_enum = parse_enum(args.evidence / "CyclopsRooms.cs", "CyclopsRooms")
        self.room_by_value = {value: name for name, value in self.room_enum.items()}
        self.prefab_by_tech = prefab_map(
            args.enttech, args.evidence / "TechType.cs", self.prefabs
        )
        shared = shared_model_cache(getattr(args, "model_cache", None))
        self.cache = BundleCache(
            shared / "bundles" if shared else self.work / "bundles",
            bundle_dir(self.game),
            args.assetstudio,
            args.dotnet,
            self.game / "Managed",
            args.schema_probe,
            # Cyclops room triggers are native BoxColliders whose
            # AssetStudio dumps are stubs; SchemaProbe physics state
            # carries their owner, trigger flag, centre and size.
            extra_dump_types={"BoxCollider"},
            canonical=shared is not None,
        )
        self.views = {}
        self.gaps = []
        self._cab_index = None
        self.ping_prefabs = {}
        self.ping_components = {}

    # ---------------------------------------------------------- loading

    def view_for(self, names, prefab_path=None, label="prefab"):
        names = sorted(set(names))
        if not names:
            raise ValueError(f"No bundles resolved for {label}")
        self.cache.prepare(names)
        key = (tuple(names), prefab_path)
        if key not in self.views:
            digest = hashlib.sha256(
                ("\0".join(names) + "\0" + str(prefab_path)).encode()
            ).hexdigest()[:20]
            folder = self.work / "views" / digest
            refs = self.cache.view(names, folder, prefab_path)
            self.views[key] = View(folder, source_links(folder, refs), refs)
        return self.views[key]

    def root_by_class_id(self, view, class_id, label):
        matches = []
        for component in view.components_named("PrefabIdentifier"):
            if str(component_scalar(component, "classId")) == str(class_id):
                matches.append(component["go"])
        matches = sorted(set(matches))
        if len(matches) != 1:
            raise ValueError(
                f"Expected one {label} prefab root for classId {class_id}; "
                f"found {len(matches)}"
            )
        return matches[0]

    def load_record(self, record, label):
        names = prefab_dependencies(
            self.catalog, record["prefab"], self.prepared_catalog
        )
        view = self.view_for(names, record["prefab"], label)
        root = self.root_by_class_id(view, record["id"], label)
        return view, root

    def load_class_id(self, class_id, label="placeholder"):
        path = self.prefabs.get(str(class_id))
        if not path:
            raise ValueError(f"Prefab classId missing from prefabs.db: {class_id}")
        return self.load_record({"id": str(class_id), "prefab": path}, label)

    def load_tech(self, tech):
        records = self.prefab_by_tech.get(tech) or []
        # prefab_map can repeat a record through duplicate EntTechData
        # rows; identity is the classId, not the row count. It can
        # also match several distinct prefabs sharing one filename
        # stem (Signal matches two), so qualify candidates by the
        # prefab root itself: its TechTag/Constructable TechType, or
        # a root component named for the TechType.
        unique = {record["id"]: record for record in records}
        candidates = [unique[key] for key in sorted(unique)]
        if len(candidates) == 1:
            record = candidates[0]
            view, root = self.load_record(record, tech)
            return record, view, root
        qualified = []
        rejected = []
        for record in candidates:
            try:
                view, root = self.load_record(record, tech)
            except ValueError as error:
                rejected.append(f"{record['prefab']} ({error})")
                continue
            names = {
                component["name"].lower()
                for component in view.components_by_go.get(root, [])
            }
            if self.candidate_tech(view, root) == tech or tech.lower() in names:
                qualified.append((record, view, root))
            else:
                rejected.append(record["prefab"])
        if len(qualified) != 1:
            paths = ", ".join(
                record["prefab"] for record, _view, _root in qualified
            ) or "none"
            raise ValueError(
                f"Expected one {tech} prefab via TechType/prefabs.db; "
                f"found {len(candidates)} candidates, "
                f"{len(qualified)} qualified ({paths}); "
                f"rejected: {', '.join(rejected) or 'none'}"
            )
        return qualified[0]

    def load_scene(self, scene_name, component_name, predicate, label):
        internal = [
            value for value in self.catalog["m_InternalIds"]
            if value.replace("\\", "/").lower().endswith("/" + scene_name.lower())
        ]
        if len(internal) != 1:
            raise ValueError(
                f"Expected one {scene_name} Addressables scene; found {len(internal)}"
            )
        names = prefab_dependencies(
            self.catalog, internal[0], self.prepared_catalog
        )
        view = self.view_for(names, internal[0], label)
        matches = [
            component for component in view.components_named(component_name)
            if predicate(component)
        ]
        roots = sorted({component["go"] for component in matches})
        if len(roots) != 1:
            raise ValueError(
                f"Expected one {label} root ({component_name}) in "
                f"{scene_name}; found {len(roots)}"
            )
        return view, roots[0]

    def load_pointer(self, view, component, pointer, label):
        target = view.resolve_pointer(component, pointer)
        if target is None:
            raise ValueError(f"Unresolved {label} prefab pointer")
        source, path_id = target
        if source == component["source"] and (source, path_id) in view.game_objects:
            return view, (source, path_id)
        bundle = Path(str(source)).name
        if not (bundle_dir(self.game) / bundle).is_file():
            # External references can name the serialized file
            # inside a bundle (CAB-…) rather than the bundle file.
            if self._cab_index is None:
                self._cab_index = bundle_index(bundle_dir(self.game))
            carrier = self._cab_index.get(bundle)
            if carrier is None:
                raise ValueError(f"Missing {label} prefab bundle: {bundle}")
            bundle = carrier.name
        single = self.view_for([bundle], label=label)
        root = (bundle, path_id)
        # Source values in a view may be fuller than the bundle name.
        if root not in single.game_objects:
            candidates = [
                go for go in single.game_objects if go[1] == path_id
            ]
            if len(candidates) != 1:
                raise ValueError(
                    f"Expected one {label} root in {bundle}; found {len(candidates)}"
                )
            root = candidates[0]
        class_id = single.class_id(root)
        if class_id and class_id in self.prefabs:
            return self.load_class_id(class_id, label)
        return single, root

    def catalog_key_internal_ids(self, key):
        keys = base64.b64decode(self.catalog["m_KeyDataString"])
        bucket_reader = Reader(base64.b64decode(self.catalog["m_BucketDataString"]))
        buckets = []
        for _ in range(bucket_reader.count()):
            offset = bucket_reader.count(128 * 1024 * 1024)
            entries = [bucket_reader.count() for _ in range(bucket_reader.count())]
            if offset >= len(keys):
                raise ValueError("Invalid Addressables key offset")
            kind = keys[offset]
            value = None
            if kind in (0, 1):
                reader = Reader(keys[offset + 1:])
                value = reader.take(reader.count(128 * 1024 * 1024)).decode(
                    "ascii" if kind == 0 else "utf-16-le"
                )
            buckets.append((value, entries))
        raw = Reader(base64.b64decode(self.catalog["m_EntryDataString"]))
        rows = [struct.unpack("<7i", raw.take(28)) for _ in range(raw.count())]
        ids = self.catalog["m_InternalIds"]
        result = []
        for value, entries in buckets:
            if value != key:
                continue
            for entry in entries:
                if not 0 <= entry < len(rows):
                    raise ValueError("Invalid Addressables location index")
                result.append(ids[rows[entry][0]])
        return result

    def load_asset_reference(self, reference, label):
        internal = [
            value for value in self.catalog_key_internal_ids(reference["guid"])
            if value.replace("\\", "/").lower().endswith(".prefab")
        ]
        if len(internal) != 1:
            raise ValueError(
                f"Expected one {label} Addressables prefab for GUID "
                f"{reference['guid']}; found {len(internal)}"
            )
        names = prefab_dependencies(
            self.catalog, internal[0], self.prepared_catalog
        )
        view = self.view_for(names, internal[0], label)
        roots = [
            go for go in view.game_objects
            if view.primary and Path(str(go[0])).name == Path(str(view.primary)).name
            and view.parent_go(go) is None
        ]
        if len(roots) != 1:
            identifier_roots = sorted({
                component["go"]
                for component in view.components_named("PrefabIdentifier")
                if view.primary
                and Path(str(component["source"])).name
                == Path(str(view.primary)).name
            })
            roots = identifier_roots
        if len(roots) != 1:
            raise ValueError(
                f"Expected one {label} prefab root in {internal[0]}; "
                f"found {len(roots)}"
            )
        return view, roots[0]

    # ---------------------------------------------------------- geometry

    def model_triangles(self, view, root, label):
        digest = hashlib.sha256(
            f"{view.folder}\0{root[0]}\0{root[1]}".encode()
        ).hexdigest()[:20]
        output = self.work / "models" / (digest + ".bin")
        ensure_dir(output.parent, parents=True, exist_ok=True)
        result = build_model(
            view.folder, view.folder, view.name(root) or label, -1,
            output, view.links, root_override=(root[1], root[0]),
        )
        if not result:
            return np.empty((0, 3, 3), dtype=np.float64)
        data = output.read_bytes()
        if len(data) < 40 or data[:8] != b"ATLAS3D1":
            raise ValueError(f"Invalid model geometry for {label}")
        vertex_count, index_count = struct.unpack_from("<II", data, 8)
        vertices = np.frombuffer(
            data, dtype="<f4", count=vertex_count * 6, offset=40
        ).reshape(vertex_count, 6)[:, :3].astype(np.float64)
        faces = np.frombuffer(
            data, dtype="<u4", count=index_count,
            offset=40 + vertex_count * 24,
        ).reshape(-1, 3)
        if len(faces) and (faces.max() >= vertex_count):
            raise ValueError(f"Invalid model faces for {label}")
        return vertices[faces] if len(faces) else np.empty((0, 3, 3))

    @staticmethod
    def transform_triangles(triangles, transform):
        if len(triangles) == 0:
            return triangles
        points = triangles.reshape(-1, 3)
        moved = points @ transform[:3, :3].T + transform[:3, 3]
        return moved.reshape(-1, 3, 3)

    def candidate_tech(self, view, go):
        for component in view.components_by_go.get(go, []):
            # Built-in Cyclops lockers carry no TechTag; the
            # CyclopsLocker component is their identity, matching
            # the save reader's host tech and imported size key.
            # Empty lockers serialize no container host in a save,
            # so Inspect lists them from these authored entries.
            if component["name"] == "CyclopsLocker":
                return "CyclopsLocker"
            if component["name"] == "TechTag":
                value = component_scalar(component, "type")
                if isinstance(value, int):
                    return self.tech_by_value.get(value)
            if component["name"] == "Constructable":
                value = component_scalar(component, "techType")
                if isinstance(value, int):
                    return self.tech_by_value.get(value)
        return None

    def is_interior_candidate(self, view, go):
        names = {c["name"] for c in view.components_by_go.get(go, [])}
        return bool(names & INTERIOR_COMPONENTS) or self.candidate_tech(view, go) is not None

    def geometry(self, view, root, label, ancestry=(), owner_class_id=None,
                 manual_spawn_gos=(), collect_interior=True,
                 collect_pings=True):
        identity = (str(view.folder), root)
        if identity in ancestry or len(ancestry) >= 12:
            self.gaps.append(f"Recursive prefab expansion stopped at {label}")
            return {"triangles": np.empty((0, 3, 3)), "interior": [], "pings": []}
        ancestry = (*ancestry, identity)
        if root not in view.go_transform:
            raise ValueError(f"Missing Transform for {label} root")
        triangles = [self.model_triangles(view, root, label)]
        interior = []
        pings = []
        if collect_pings:
            pings.extend(self.collect_pings(view, root, owner_class_id))
        descendants = [
            go for go in view.descendants(root)
            if all(view.active(node) for node in view.ancestors(go, root))
        ]
        # Placeholder and proven spawner expansion.
        for go in descendants:
            for component in view.components_by_go.get(go, []):
                child = None
                transform = None
                child_label = label
                if component["name"] == "PrefabPlaceholder":
                    class_id = component_scalar(component, "prefabClassId")
                    if not class_id:
                        continue
                    child_view, child_root = self.load_class_id(
                        str(class_id), f"{label} placeholder"
                    )
                    child = (child_view, child_root, str(class_id))
                    transform = view.matrix_relative(go, root)
                    child_label = f"{label}/{view.name(go)}"
                elif component["name"] == "AddressablesPrefabSpawn":
                    spawn_type = component_scalar(component, "spawnType")
                    if spawn_type not in AUTO_SPAWN_TYPES and go not in manual_spawn_gos:
                        continue
                    reference = component_asset_reference(component, "prefab")
                    if reference is None:
                        raise ValueError(
                            f"Missing Addressables prefab reference in {label}"
                        )
                    child_view, child_root = self.load_asset_reference(
                        reference, f"{label} spawn"
                    )
                    child = (child_view, child_root, child_view.class_id(child_root))
                    attach = component_pointer(component, "attachToParent")
                    attach_go = view.transform_go(component, attach) if attach else None
                    parent_matrix = (
                        view.matrix_relative(attach_go, root)
                        if attach_go is not None
                        else view.matrix_relative(go, root)
                    )
                    if parent_matrix is None:
                        raise ValueError(f"Unresolved spawner parent in {label}")
                    if component_scalar(component, "usePrefabTransformAsLocal"):
                        local = child_view.local_matrix(child_root)
                    elif component_scalar(component, "useCurrentTransformAsLocal"):
                        spawner_local = view.local_matrix(go)
                        child_local = child_view.local_matrix(child_root)
                        local = spawner_local.copy()
                        # SpawnObj sets position/rotation only; the
                        # prefab root scale is retained.
                        scale = np.linalg.norm(child_local[:3, :3], axis=0)
                        rotation = local[:3, :3]
                        norms = np.linalg.norm(rotation, axis=0)
                        norms[norms == 0] = 1
                        local[:3, :3] = (rotation / norms) * scale
                    elif component_scalar(component, "keepScale") is not False:
                        child_local = child_view.local_matrix(child_root)
                        local = np.eye(4)
                        local[:3, :3] = np.diag(
                            np.linalg.norm(child_local[:3, :3], axis=0)
                        )
                    else:
                        local = np.eye(4)
                    transform = parent_matrix @ local
                    child_label = f"{label}/{view.name(go)}"
                if child is None or transform is None:
                    continue
                child_view, child_root, child_class_id = child
                expanded = self.geometry(
                    child_view, child_root, child_label, ancestry,
                    owner_class_id=child_class_id,
                    collect_interior=collect_interior,
                    collect_pings=collect_pings,
                )
                triangles.append(
                    self.transform_triangles(expanded["triangles"], transform)
                )
                for entry in expanded["interior"]:
                    entry = dict(entry)
                    entry_matrix = transform @ trs_matrix(
                        entry["position"], entry["rotation"], (1, 1, 1)
                    )
                    entry["position"], entry["rotation"] = decompose(entry_matrix)
                    interior.append(entry)
                for ping in expanded["pings"]:
                    ping = dict(ping)
                    ping["node_path"] = (
                        view.node_path(go, root) + "/" + ping["node_path"]
                    ).strip("/")
                    pings.append(ping)
        if collect_interior:
            candidates = []
            for go in descendants:
                if go == root or not self.is_interior_candidate(view, go):
                    continue
                if any(
                    ancestor != go and ancestor != root
                    and self.is_interior_candidate(view, ancestor)
                    for ancestor in view.ancestors(go, root)
                ):
                    continue
                candidates.append(go)
            for go in candidates:
                subtree = self.geometry(
                    view, go, f"{label}/{view.name(go)}", ancestry,
                    collect_interior=False, collect_pings=False,
                )
                polygons, holes = polygons_from_triangles(subtree["triangles"])
                transform = view.matrix_relative(go, root)
                if transform is None:
                    continue
                position, rotation = decompose(transform)
                interior.append({
                    "name": view.name(go),
                    "tech": self.candidate_tech(view, go),
                    "position": position,
                    "rotation": rotation,
                    "polygons": polygons,
                    "holes": holes,
                })
        combined = (
            np.concatenate([item for item in triangles if len(item)])
            if any(len(item) for item in triangles)
            else np.empty((0, 3, 3), dtype=np.float64)
        )
        return {"triangles": combined, "interior": interior, "pings": pings}

    # ---------------------------------------------------------- pings

    def collect_pings(self, view, root, owner_class_id=None):
        result = []
        for component in view.components_named("PingInstance", root):
            go = component["go"]
            if not all(view.active(node) for node in view.ancestors(go, root)):
                continue
            ping_value = component_scalar(component, "pingType")
            if not isinstance(ping_value, int) or ping_value not in self.ping_by_value:
                raise ValueError(
                    f"Unknown PingType {ping_value!r} at {view.node_path(go, root)}"
                )
            origin_pointer = component_pointer(component, "origin")
            origin_go = view.transform_go(component, origin_pointer)
            if origin_go is None:
                raise ValueError(
                    f"Missing PingInstance origin at {view.node_path(go, root)}"
                )
            ping_matrix = view.matrix_relative(go, root)
            origin_matrix = view.matrix_relative(origin_go, root)
            if ping_matrix is None or origin_matrix is None:
                raise ValueError(
                    f"Unresolved PingInstance transform at {view.node_path(go, root)}"
                )
            offset = np.linalg.inv(ping_matrix) @ np.append(
                origin_matrix[:3, 3], 1.0
            )
            owner_component = None
            for ancestor in view.ancestors(go, root):
                names = {
                    item["name"]
                    for item in view.components_by_go.get(ancestor, [])
                }
                found = [
                    name
                    for name in PING_OWNER_COMPONENTS
                    + OPTIONAL_PING_OWNER_COMPONENTS
                    if name in names
                ]
                if found:
                    owner_component = found[0]
                    break
            class_id = owner_class_id or view.class_id(root)
            if class_id is None:
                for ancestor in view.ancestors(go, root):
                    class_id = view.class_id(ancestor)
                    if class_id:
                        break
            display = component_scalar(component, "displayPingInManager")
            visible = component_scalar(component, "visible")
            color = component_scalar(component, "colorIndex")
            result.append({
                "ping_type": self.ping_by_value[ping_value],
                "ping_type_value": ping_value,
                "display_in_manager": True if display is None else bool(display),
                "origin": [round(float(value), 6) for value in offset[:3]],
                "owner_class_id": class_id,
                "node_path": view.node_path(go, root),
                "default_visible": True if visible is None else bool(visible),
                "default_color_index": int(color) if isinstance(color, int) else 0,
                "_owner_component": owner_component,
            })
        return result

    def register_pings(self, pings, label):
        for ping in pings:
            public = {key: value for key, value in ping.items()
                      if not key.startswith("_")}
            class_id = public.get("owner_class_id")
            if class_id:
                existing = self.ping_prefabs.get(str(class_id))
                if existing is not None and existing != public:
                    raise ValueError(
                        f"Ambiguous ping metadata for classId {class_id} ({label})"
                    )
                self.ping_prefabs[str(class_id)] = public
            owner = ping.get("_owner_component")
            if owner:
                existing = self.ping_components.get(owner)
                core = ("ping_type", "ping_type_value", "display_in_manager",
                        "origin", "default_visible", "default_color_index")
                if existing is not None and any(
                    existing[key] != public[key] for key in core
                ):
                    raise ValueError(
                        f"Ambiguous ping metadata for {owner} ({label})"
                    )
                if existing is None:
                    self.ping_components[owner] = public

    # ---------------------------------------------------------- structures

    def decks(self, view, root, triangles, interior, cyclops=False):
        if not cyclops:
            y_values = triangles[:, :, 1]
            polygons, holes = polygons_from_triangles(triangles)
            return [{
                "name": view.name(root),
                "level": 0,
                "y_range": [round(float(y_values.min()), 3),
                            round(float(y_values.max()), 3)],
                "polygons": polygons,
                "holes": holes,
                "interior": interior,
            }]
        rooms = []
        for component in view.components_named("RoomLinks", root):
            go = component["go"]
            room_value = component_scalar(component, "room")
            if not isinstance(room_value, int) or room_value not in self.room_by_value:
                raise ValueError(f"Unknown Cyclops room {room_value!r}")
            # Real Cyclops RoomLinks sit on FX/FireSpawnPoints room
            # nodes, each carrying its trigger BoxCollider on the
            # same GameObject (native fields via physics state).
            # Union same-node and descendant trigger bounds.
            colliders = []
            for descendant in view.descendants(go):
                for item in view.colliders_by_go.get(descendant, []):
                    if item["kind"] != "BoxCollider":
                        continue
                    if not item["document"].get("m_IsTrigger"):
                        continue
                    colliders.append((descendant, item["document"]))
            if not colliders:
                raise ValueError(
                    f"No Cyclops room trigger BoxCollider under "
                    f"{view.node_path(go, root)} "
                    f"({len(view.descendants(go))} descendant nodes)"
                )
            moved_corners = []
            for collider_go, document in colliders:
                def vector(field, default, document=document):
                    value = document.get(field) or {}
                    return np.asarray([
                        float(value.get(axis, value.get(axis.lower(), default[i])))
                        for i, axis in enumerate("XYZ")
                    ], dtype=np.float64)
                center = vector("m_Center", (0, 0, 0))
                size = np.abs(vector("m_Size", (0, 0, 0)))
                if not np.isfinite(size).all() or (size <= 0).any():
                    raise ValueError("Invalid Cyclops room trigger bounds")
                transform = view.matrix_relative(collider_go, root)
                if transform is None:
                    raise ValueError("Unresolved Cyclops room trigger transform")
                corners = np.asarray([
                    center + np.asarray([x, y, z]) * size / 2
                    for x in (-1, 1) for y in (-1, 1) for z in (-1, 1)
                ])
                moved_corners.append(
                    corners @ transform[:3, :3].T + transform[:3, 3]
                )
            moved = np.vstack(moved_corners)
            rooms.append({
                "name": self.room_by_value[room_value],
                "value": room_value,
                "y_range": [float(moved[:, 1].min()), float(moved[:, 1].max())],
            })
        if not rooms:
            raise ValueError("No Cyclops RoomLinks triggers found")
        rooms.sort(key=lambda room: (sum(room["y_range"]) / 2, room["value"]))
        groups = []
        for room in rooms:
            if groups and room["y_range"][0] <= groups[-1]["y_range"][1] + 0.01:
                groups[-1]["rooms"].append(room)
                groups[-1]["y_range"][0] = min(
                    groups[-1]["y_range"][0], room["y_range"][0]
                )
                groups[-1]["y_range"][1] = max(
                    groups[-1]["y_range"][1], room["y_range"][1]
                )
            else:
                groups.append({"rooms": [room], "y_range": list(room["y_range"])})
        decks = []
        for level, group in enumerate(groups):
            y_min, y_max = group["y_range"]
            polygons, holes = polygons_from_triangles(
                clip_triangles_y(triangles, y_min, y_max)
            )
            if not polygons:
                raise ValueError("Cyclops deck produced no footprint")
            deck_interior = []
            for entry in interior:
                y = entry["position"][1]
                distances = [
                    0.0 if item["y_range"][0] <= y <= item["y_range"][1]
                    else min(abs(y - item["y_range"][0]),
                             abs(y - item["y_range"][1]))
                    for item in groups
                ]
                if int(np.argmin(distances)) == level:
                    deck_interior.append(entry)
            decks.append({
                "name": ", ".join(
                    room["name"]
                    for room in sorted(group["rooms"], key=lambda r: r["value"])
                ),
                "level": level,
                "y_range": [round(y_min, 3), round(y_max, 3)],
                "polygons": polygons,
                "holes": holes,
                "interior": deck_interior,
            })
        return decks

    def structure(self, key, tech, view, root, record=None, cyclops=False,
                  manual_spawn_gos=()):
        owner_class_id = record["id"] if record else view.class_id(root)
        expanded = self.geometry(
            view, root, key, owner_class_id=owner_class_id,
            manual_spawn_gos=manual_spawn_gos,
        )
        triangles = expanded["triangles"]
        if len(triangles) == 0:
            raise ValueError(f"{key} prefab/scene produced no geometry")
        self.register_pings(expanded["pings"], key)
        points = triangles.reshape(-1, 3)
        bounds = [
            *[round(float(value), 3) for value in points.min(axis=0)],
            *[round(float(value), 3) for value in points.max(axis=0)],
        ]
        class_ids = []
        for value in (record["id"] if record else None, view.class_id(root)):
            if value and str(value) not in class_ids:
                class_ids.append(str(value))
        if not class_ids:
            self.gaps.append(f"{key} root has no PrefabIdentifier classId")
        footprint = {
            "bounds": bounds,
            "decks": self.decks(
                view, root, triangles, expanded["interior"], cyclops=cyclops
            ),
        }
        if not any(deck["polygons"] for deck in footprint["decks"]):
            raise ValueError(f"{key} produced no footprint polygons")
        return {
            "tech": tech,
            "class_ids": class_ids,
            "footprint": footprint,
        }

    def exosuit_arms(self, view, root):
        components = [
            component for component in view.components_named("Exosuit", root)
            if component["go"] == root
        ]
        if len(components) != 1:
            raise ValueError(
                f"Expected one Exosuit component on Prawn Suit root; "
                f"found {len(components)}"
            )
        component = components[0]
        attach = {}
        for side, field in (("left", "leftArmAttach"),
                            ("right", "rightArmAttach")):
            pointer = component_pointer(component, field)
            go = view.transform_go(component, pointer)
            if go is None:
                raise ValueError(f"Missing Exosuit {field} transform")
            transform = view.matrix_relative(go, root)
            if transform is None:
                raise ValueError(f"Unresolved Exosuit {field} transform")
            attach[side] = decompose(transform)
        entries = []
        document = component.get("json")
        if isinstance(document, dict) and isinstance(document.get("armPrefabs"), list):
            for entry in document["armPrefabs"]:
                if isinstance(entry, dict):
                    prefab = entry.get("prefab") or {}
                    entries.append((
                        entry.get("techType"),
                        {"file_id": int(prefab.get("m_FileID", 0)),
                         "path_id": int(prefab.get("m_PathID") or 0)},
                    ))
        else:
            block = _field_block(component.get("text"), "armPrefabs")
            for entry in re.split(r"\n[ \t]*\[\d+\][^\n]*", block)[1:]:
                tech = re.search(r"\btechType = (-?\d+)", entry)
                prefab = re.search(
                    r"PPtr<GameObject>\s+prefab\b[^\n]*\n"
                    r"(?:[ \t]*int m_FileID = (-?\d+)\n)?"
                    r"[ \t]*SInt64 m_PathID = (-?\d+)",
                    entry,
                )
                if tech and prefab:
                    entries.append((
                        int(tech[1]),
                        {"file_id": int(prefab[1] or 0),
                         "path_id": int(prefab[2])},
                    ))
        if not entries:
            raise ValueError("Exosuit armPrefabs missing")
        arms = {}
        for tech_value, pointer in entries:
            tech = self.tech_by_value.get(tech_value)
            if not tech:
                raise ValueError(f"Unknown Exosuit arm TechType {tech_value!r}")
            if tech in arms:
                raise ValueError(f"Ambiguous Exosuit arm prefab for {tech}")
            arm_view, arm_root = self.load_pointer(
                view, component, pointer, tech
            )
            expanded = self.geometry(
                arm_view, arm_root, tech, collect_interior=False,
                collect_pings=False,
            )
            polygons, holes = polygons_from_triangles(expanded["triangles"])
            if not polygons:
                raise ValueError(f"{tech} arm produced no footprint")
            arms[tech] = {}
            for side in ("left", "right"):
                position, rotation = attach[side]
                side_polygons = polygons
                side_holes = holes
                if side == "right":
                    # IExosuitArm.SetSide mirrors the right arm in X.
                    side_polygons = [
                        [[-point[0], point[1]] for point in polygon]
                        for polygon in polygons
                    ]
                    side_holes = [
                        [[-point[0], point[1]] for point in hole]
                        for hole in holes
                    ]
                arms[tech][side] = {
                    "position": position,
                    "rotation": rotation,
                    "polygons": side_polygons,
                    "holes": side_holes,
                }
        return arms

    # ---------------------------------------------------------- other pings

    def ping_owner_tech(self, tech):
        record, view, root = self.load_tech(tech)
        pings = self.collect_pings(view, root, record["id"])
        if not pings:
            raise ValueError(f"No PingInstance found in {tech} prefab")
        self.register_pings(pings, tech)
        return record, view, root

    def scene_components(self):
        bundles = sorted(
            path.name
            for prefix in ("main.unity_", "essentials.unity_")
            for path in bundle_dir(self.game).glob(prefix + "*.bundle")
        )
        if not bundles:
            raise ValueError("Main/essentials scene bundles missing")
        return self.view_for(bundles, label="main/essentials scenes")

    def follow_ping_prefab(self, view, component, field, label):
        pointer = component_pointer(component, field)
        if pointer is None or not pointer.get("path_id"):
            raise ValueError(f"Missing {label} prefab pointer")
        prefab_view, root = self.load_pointer(view, component, pointer, label)
        pings = self.collect_pings(
            prefab_view, root, prefab_view.class_id(root)
        )
        if not pings:
            raise ValueError(f"No PingInstance found in {label} prefab")
        self.register_pings(pings, label)
        return pings

    def localisation(self):
        language = jsonc(self.args.language)
        if not isinstance(language, dict):
            raise ValueError("Invalid English localisation file")
        required = [
            "Ping" + name for name in self.ping_enum if name != "None"
        ] + [
            "SeamothDefaultName", "ExosuitDefaultName",
            "MapRoomCameraInfo", "SunbeamRendezvousLocation",
        ]
        optional = ["BeaconDefaultPrefix"]
        result = {}
        missing = []
        for key in required + optional:
            value = language.get(key)
            if isinstance(value, str) and value:
                result[key] = value
            elif key in optional or key in (
                "PingBase", "PingSunbeam", "PingControlRoom"
            ):
                missing.append(key)
            else:
                raise ValueError(f"Missing localisation key: {key}")
        if missing:
            self.gaps.append(
                "Missing optional localisation keys: " + ", ".join(missing)
            )
        # Story/chip signal labels are descriptionKeys such as
        # Signal_DegasiJellyBase, chosen by goal data at runtime,
        # so export the whole Signal_* family from the imported
        # language file rather than a hard-coded key list. Without
        # this the save reader fell back to the raw key.
        for key, value in language.items():
            if key.startswith("Signal_") and isinstance(value, str) and value:
                result[key] = value
        return result

    def extract(self):
        structures = {}
        _record, view, root = self.load_tech("Seamoth")
        structures["Seamoth"] = self.structure(
            "Seamoth", "Seamoth", view, root, _record
        )
        record, view, root = self.load_tech("Exosuit")
        prawn = self.structure("PrawnSuit", "Exosuit", view, root, record)
        prawn["arms"] = self.exosuit_arms(view, root)
        structures["PrawnSuit"] = prawn
        view, root = self.load_scene(
            "cyclops.unity", "SubRoot",
            lambda component: component_scalar(component, "isCyclops") is True,
            "Cyclops",
        )
        structures["Cyclops"] = self.structure(
            "Cyclops", "Cyclops", view, root, cyclops=True
        )
        view, root = self.load_scene(
            "escapepod.unity", "EscapePod", lambda component: True, "Lifepod"
        )
        manual = set()
        escape_components = [
            component for component in view.components_named("EscapePod", root)
            if component["go"] == root
        ]
        if len(escape_components) != 1:
            raise ValueError("Expected one EscapePod component on Lifepod root")
        escape = escape_components[0]
        for field in ("radioSpawner",):
            pointer = component_pointer(escape, field)
            go = view.transform_go(escape, pointer)
            if go is not None:
                manual.add(go)
        for pointer in component_pointer_array(escape, "moduleSpawners"):
            go = view.transform_go(escape, pointer)
            if go is not None:
                manual.add(go)
        structures["Lifepod"] = self.structure(
            "Lifepod", "EscapePod", view, root, manual_spawn_gos=manual
        )

        for tech in ("Beacon", "MapRoomCamera", "RocketBase", "Signal"):
            _record, owner_view, owner_root = self.ping_owner_tech(tech) \
                if tech != "Signal" else (None, None, None)
            if tech == "Signal":
                record, owner_view, owner_root = self.load_tech("Signal")
                signals = [
                    component
                    for component in owner_view.components_named("Signal", owner_root)
                    if component["go"] == owner_root
                ]
                if len(signals) != 1:
                    raise ValueError("Expected one Signal component on Signal prefab")
                self.follow_ping_prefab(
                    owner_view, signals[0], "pingPrefab", "Signal ping"
                )

        scene_view = self.scene_components()
        trackers = scene_view.components_named("OnGoalUnlockTracker")
        tracker_prefabs = set()
        for tracker in trackers:
            pointer = component_pointer(tracker, "signalPrefab")
            if pointer and pointer.get("path_id"):
                tracker_prefabs.add(
                    (tracker["source"], pointer["file_id"], pointer["path_id"])
                )
        if not tracker_prefabs:
            self.gaps.append("No OnGoalUnlockTracker signal prefab found")
        followed = set()
        for tracker in trackers:
            pointer = component_pointer(tracker, "signalPrefab")
            identity = (
                tracker["source"], pointer["file_id"], pointer["path_id"]
            ) if pointer and pointer.get("path_id") else None
            if identity and identity not in followed:
                followed.add(identity)
                self.follow_ping_prefab(
                    scene_view, tracker, "signalPrefab", "Story signal ping"
                )

        sunbeam = {
            "position": None,
            "label_key": "SunbeamRendezvousLocation",
            "ping_type": "Sunbeam",
            "ping_type_value": self.ping_enum.get("Sunbeam"),
            "default_visible": None,
            "default_color_index": None,
            "display_in_manager": None,
        }
        countdowns = scene_view.components_named("uGUI_SunbeamCountdown")
        if len(countdowns) != 1:
            self.gaps.append(
                f"Expected one uGUI_SunbeamCountdown; found {len(countdowns)}"
            )
        else:
            countdown = countdowns[0]
            position = component_vector(countdown, "rendevouzLocation")
            if position is None or not all(math.isfinite(v) for v in position):
                self.gaps.append("Sunbeam rendezvous position missing")
            else:
                sunbeam["position"] = [round(float(v), 6) for v in position]
            try:
                pings = self.follow_ping_prefab(
                    scene_view, countdown, "sunbeamSignalPrefab",
                    "Sunbeam signal ping",
                )
            except ValueError as error:
                self.gaps.append(str(error))
            else:
                if len(pings) != 1:
                    self.gaps.append(
                        f"Expected one Sunbeam PingInstance; found {len(pings)}"
                    )
                else:
                    ping = pings[0]
                    sunbeam.update({
                        "ping_type": ping["ping_type"],
                        "ping_type_value": ping["ping_type_value"],
                        "default_visible": ping["default_visible"],
                        "default_color_index": ping["default_color_index"],
                        "display_in_manager": ping["display_in_manager"],
                    })

        missing_components = [
            name for name in PING_OWNER_COMPONENTS
            if name not in self.ping_components
        ]
        if missing_components:
            raise ValueError(
                "Missing ping metadata for owner components: "
                + ", ".join(missing_components)
            )
        return {
            "version": 1,
            "structures": structures,
            "ping_prefabs": self.ping_prefabs,
            "ping_components": self.ping_components,
            "localisation": self.localisation(),
            "sunbeam": sunbeam,
            "provenance": {
                "coordinates": "Unity prefab local metres; polygons are [x, z], y is up",
                "ping_origin": "Local offset in PingInstance object space",
                "gaps": self.gaps,
            },
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("game", "output", "work", "assetstudio", "schema-probe",
                 "enttech", "evidence", "language"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--dotnet", default="dotnet")
    parser.add_argument("--model-cache", type=Path)
    args = parser.parse_args()
    document = Extractor(args).extract()
    ensure_dir(args.output.parent, parents=True, exist_ok=True)
    args.output.write_text(
        json.dumps(document, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )
    print(json.dumps({
        "event": "save-floorplans",
        "structures": sorted(document["structures"]),
        "ping_prefabs": len(document["ping_prefabs"]),
        "ping_components": sorted(document["ping_components"]),
        "gaps": document["provenance"]["gaps"],
    }))


if __name__ == "__main__":
    main()
