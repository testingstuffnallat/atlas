"""Import actual placement query volumes and physical colliders in model-root space.

No render bounds are promoted to collision geometry. Native collider fields come
from SchemaProbe's version-checked reader, because AssetStudio omits them. Unknown
layouts and sheared OBBs remain explicit limitations, not invented boxes.
"""

from __future__ import annotations
import math, re
from pathlib import Path
import numpy as np
from extract_encyclopedia_prefabs import index, json_file, matrix

COLLIDER_TYPES = {"BoxCollider", "SphereCollider", "CapsuleCollider", "MeshCollider"}
_VECTOR_PATTERNS = {
    (name, count): re.compile(
        r"(?:Vector3|Quaternion) "
        + re.escape(name)
        + r"\s+"
        + r"\s+".join(
            r"float " + c + r" = ([-+\d.eE]+)" for c in "xyzw"[:count]
        )
    )
    for name, count in (("position", 3), ("extents", 3), ("rotation", 4))
}


def _vector(text, name, count=3):
    pattern = _VECTOR_PATTERNS.get((name, count))
    if pattern is None:
        pattern = re.compile(
            r"(?:Vector3|Quaternion) "
            + re.escape(name)
            + r"\s+"
            + r"\s+".join(
                r"float " + c + r" = ([-+\d.eE]+)" for c in "xyzw"[:count]
            )
        )
    match = pattern.search(text)
    return [float(match[i + 1]) for i in range(count)] if match else None


def _matrix(position=None, rotation=None, scale=None):
    return np.asarray(
        matrix(
            dict(zip("XYZ", position or [0, 0, 0])),
            dict(zip("XYZW", rotation or [0, 0, 0, 1])),
            dict(zip("XYZ", scale or [1, 1, 1])),
        ),
        dtype=float,
    )


def _point(transform, p):
    return (transform @ np.asarray([*p, 1.0]))[:3].tolist()


def _basis(transform):
    columns = transform[:3, :3].T
    scales = np.linalg.norm(columns, axis=1)
    if np.any(scales < 1e-8):
        raise ValueError("Zero-scale collision transform")
    axes = columns / scales[:, None]
    if np.max(np.abs(axes @ axes.T - np.eye(3))) > 0.001:
        raise ValueError("Sheared collision OBB requires native physics")
    return axes.tolist(), scales


def _obb(transform, center, half, rotation=None):
    transform = transform @ _matrix(center, rotation)
    axes, scales = _basis(transform)
    return dict(
        center=_point(transform, [0, 0, 0]),
        axes=axes,
        half=(np.abs(np.asarray(half)) * scales).tolist(),
    )


def convex_hull(points):
    """Bounded incremental hull of collider vertices, with outward winding.

    Unity's hull cooking tolerances may differ; this preserves convex volume
    instead of using a render bounding box or an open triangle surface.
    """
    p = np.unique(np.asarray(points, dtype=float), axis=0)
    if len(p) < 4 or len(p) > 20000:
        raise ValueError("Unsupported convex collider vertex count")
    a = 0
    b = int(np.argmax(np.linalg.norm(p - p[a], axis=1)))
    c = int(np.argmax(np.linalg.norm(np.cross(p - p[a], p[b] - p[a]), axis=1)))
    normal = np.cross(p[b] - p[a], p[c] - p[a])
    normal /= max(np.linalg.norm(normal), 1e-12)
    d = int(np.argmax(np.abs((p - p[a]) @ normal)))
    if abs(np.dot(p[d] - p[a], normal)) < 1e-6:
        raise ValueError("Degenerate convex collider")
    inside = np.mean(p[[a, b, c, d]], axis=0)

    def face(i, j, k):
        return (
            (i, k, j)
            if np.dot(np.cross(p[j] - p[i], p[k] - p[i]), inside - p[i]) > 0
            else (i, j, k)
        )

    faces = [face(a, b, c), face(a, d, b), face(a, c, d), face(b, d, c)]
    for n in range(len(p)):
        visible = []
        for f in faces:
            normal = np.cross(p[f[1]] - p[f[0]], p[f[2]] - p[f[0]])
            if np.dot(normal, p[n] - p[f[0]]) > 1e-7 * np.linalg.norm(normal):
                visible.append(f)
        if not visible:
            continue
        edges = {}
        for f in visible:
            for i, j in zip(f, (*f[1:], f[0])):
                key = tuple(sorted((i, j)))
                edges[key] = None if key in edges else (i, j)
        visible_set = set(visible)
        faces = [f for f in faces if f not in visible_set]
        faces.extend(
            face(i, j, n) for edge in edges.values() if edge for i, j in [edge]
        )
        if len(faces) > 50000:
            raise ValueError("Convex collider hull exceeds budget")
    return [[p[i].tolist() for i in f] for f in faces]


def physics(folder, root_override=None, links=None, hierarchy=None):
    """Read one root hierarchy. `root_override` is (GameObject PathID, source).

    The returned fields can be flattened onto a Piece. A missing/incomplete
    native sidecar is reported rather than treated as proof of empty space.
    Plain PrefabSpawn targets are separate roots instantiated under the
    spawner/attach transform, so their colliders and bounds are read in
    the same instance walk as the authored hierarchy; sources merged
    into the view that no spawn reaches are never read.
    """
    from extract_encyclopedia_prefabs import PrefabHierarchy

    folder = Path(folder)
    rows = index(folder)
    links = links or {}
    hierarchy = hierarchy or {}
    primary = (
        (folder / "primary-source").read_text(encoding="utf-8-sig")
        if (folder / "primary-source").is_file()
        else None
    )
    # Render state carries the primary and spawn-reachable sources;
    # physics state carries collider records for view sources. Merge
    # per source so spawned-source colliders resolve either way.
    states = {}
    for name in ("render-state.json", "physics-state.json"):
        path = folder / name
        if path.is_file():
            document = json_file(path)
            if isinstance(document, dict):
                for source, records in document.items():
                    if isinstance(records, dict):
                        states.setdefault(source, {}).update(records)
    root = root_override
    if root is not None:
        root = (str(root[1]), int(root[0]))
        root_source = root[0]
    else:
        root_source = primary
    prefab = PrefabHierarchy(
        rows,
        links,
        kinds=("GameObject", "Transform", "RectTransform"),
        mono_behaviours="all",
        state=states,
        root_source=root_source,
    )
    result = {
        "collision_queries": [],
        "physical_colliders": [],
        "physics_complete": True,
        "physics_unsupported": [],
    }
    if root is None:
        prefab.load_source(primary)
        choices = [
            go
            for go, tid in prefab.go_transform.items()
            if (primary is None or go[0] == primary)
            and prefab.parents.get(tid) is None
        ]
        root = choices[0] if len(choices) == 1 else None
    if root is not None:
        prefab.load_source(root[0])
    if root is None or root not in prefab.go_transform:
        result.update(
            physics_complete=False,
            physics_unsupported=["Cannot resolve physics prefab root"],
        )
        return result
    constructable_names = set(hierarchy.get("Constructable", []))
    obstacle_names = set(hierarchy.get("IObstacle", []))

    # One context per GameObject instance: a spawned prefab under two
    # spawners has two collider sets at two transforms.
    contexts = {}
    for node in prefab.walk(root, np.eye(4).tolist()):
        go = node["go"]
        family = node["family"]
        names = [
            name
            for ancestor in family
            for _ident, name, _text in prefab.mono_components.get(ancestor, [])
        ]
        state = states.get(go[0], {}).get(str(go[1]), {})
        context = dict(
            owner_game_object=str(go[1]),
            owner_name=prefab.names.get(go, ""),
            ancestor_components=names,
            active=node["active"],
            layer=(
                node["layer_override"]
                if node["layer_override"] is not None
                else state.get("layer")
            ),
            tag_id=state.get("tag_id"),
            constructable=any(name in constructable_names for name in names)
            if "Constructable" in hierarchy
            else None,
            obstacle=any(name in obstacle_names for name in names)
            if "IObstacle" in hierarchy
            else None,
        )
        contexts.setdefault(go, []).append(
            (np.asarray(node["world"], dtype=float), context, node["instance_key"])
        )

    def instance_id(base, instance_key):
        return base if not instance_key else f"{base}@{instance_key!r}"

    for owner, instances in contexts.items():
        for ident, name, text in prefab.mono_components.get(owner, []):
            if name != "ConstructableBounds":
                continue
            center = _vector(text, "position")
            half = _vector(text, "extents")
            rotation = _vector(text, "rotation", 4)
            for transform, ctx, instance_key in instances:
                try:
                    if center is None or half is None:
                        raise ValueError("Missing ConstructableBounds fields")
                    # A zero quaternion is Unity's distinguished identity, not NaN.
                    if rotation and sum(v * v for v in rotation) < 1e-8:
                        rotation = [0, 0, 0, 1]
                    volume = _obb(transform, center, half, rotation)
                    volume.update(
                        id=instance_id(owner[0] + "|" + str(ident), instance_key),
                        source="ConstructableBounds",
                        **ctx,
                    )
                    result["collision_queries"].append(volume)
                except ValueError as error:
                    result["physics_complete"] = False
                    result["physics_unsupported"].append(str(error))
    mesh_index = (
        json_file(folder / "mesh-index.json")
        if (folder / "mesh-index.json").is_file()
        else {}
    )
    for source, records in states.items():
        if source not in prefab.loaded_sources:
            # State for dependency sources no spawn reaches is not
            # this model's physics, supported or otherwise.
            continue
        for ident, data in records.items():
            if data.get("kind") not in COLLIDER_TYPES:
                continue
            if not data.get("game_object"):
                result["physics_complete"] = False
                result["physics_unsupported"].append(
                    data.get("reason", "Native collider fields unavailable")
                )
                continue
            owner = (source, int(data["game_object"]))
            instances = contexts.get(owner)
            if not instances:
                continue
            for transform, ctx, instance_key in instances:
                record = dict(
                    id=instance_id(source + "|" + str(ident), instance_key),
                    source=data["kind"],
                    enabled=data.get("enabled", False),
                    trigger=data.get("trigger", False),
                    **ctx,
                )
                if not data.get("supported"):
                    if record["active"] and record["enabled"]:
                        result["physics_complete"] = False
                        result["physics_unsupported"].append(
                            data.get("reason", "Unknown native collider layout")
                        )
                    continue
                try:
                    kind = data["kind"]
                    record["supported"] = True
                    if kind == "BoxCollider":
                        record.update(
                            kind="box",
                            **_obb(
                                transform, data["center"], [v / 2 for v in data["size"]]
                            ),
                        )
                    elif kind == "SphereCollider":
                        _, scale = _basis(transform)
                        record.update(
                            kind="sphere",
                            center=_point(transform, data["center"]),
                            radius=float(data["radius"]) * float(max(scale)),
                        )
                    elif kind == "CapsuleCollider":
                        axes, scale = _basis(transform)
                        direction = int(data["direction"])
                        radius = float(data["radius"]) * float(
                            max(scale[i] for i in range(3) if i != direction)
                        )
                        half = max(
                            0, float(data["height"]) * float(scale[direction]) / 2 - radius
                        )
                        center = np.asarray(_point(transform, data["center"]))
                        axis = np.asarray(axes[direction])
                        record.update(
                            kind="capsule",
                            center=center.tolist(),
                            radius=radius,
                            segment=[
                                (center - axis * half).tolist(),
                                (center + axis * half).tolist(),
                            ],
                        )
                    else:
                        pointer = data["mesh"]
                        target = (
                            source
                            if not pointer["file_id"]
                            else links.get((source, pointer["file_id"]))
                        )
                        path = mesh_index.get(str(target) + "|" + str(pointer["path_id"]))
                        if not path:
                            raise ValueError("MeshCollider mesh was not exported")
                        points = []
                        triangles = []
                        for line in Path(path).read_text(encoding="utf-8-sig").splitlines():
                            if line.startswith("v "):
                                p = [float(v) for v in line.split()[1:4]]
                                p[0] *= -1
                                points.append(_point(transform, p))
                            elif line.startswith("f "):
                                ids = [int(v.split("/")[0]) - 1 for v in line.split()[1:]]
                                for j in range(1, len(ids) - 1):
                                    triangles.append(
                                        [points[ids[0]], points[ids[j + 1]], points[ids[j]]]
                                    )
                        if len(triangles) > 200_000:
                            raise ValueError("MeshCollider exceeds bounded triangle budget")
                        if data.get("convex"):
                            triangles = convex_hull(points)
                        record.update(
                            kind="convex" if data.get("convex") else "mesh",
                            triangles=triangles,
                            center=np.mean(np.asarray(points), axis=0).tolist(),
                        )
                    result["physical_colliders"].append(record)
                except (ValueError, IndexError, KeyError) as error:
                    result["physics_complete"] = False
                    result["physics_unsupported"].append(str(error))
    result["physics_unsupported"] = sorted(set(result["physics_unsupported"]))
    return result


def transform_physics(data, position, yaw):
    """Compose an authored generator part into an assembled room's local pose."""
    import copy

    result = copy.deepcopy(data)
    a = math.radians(yaw)
    c, s = math.cos(a), math.sin(a)
    r = np.array([[c, 0, s], [0, 1, 0], [-s, 0, c]])
    offset = np.asarray(position)

    def point(p):
        return (r @ np.asarray(p) + offset).tolist()

    for record in result.get("collision_queries", []) + result.get(
        "physical_colliders", []
    ):
        record["id"] = record["id"] + "@" + ",".join(str(v) for v in [*position, yaw])
        if "center" in record:
            record["center"] = point(record["center"])
        if "axes" in record:
            record["axes"] = [
                (r @ np.asarray(axis)).tolist() for axis in record["axes"]
            ]
        if "segment" in record:
            record["segment"] = [point(p) for p in record["segment"]]
        if "triangles" in record:
            record["triangles"] = [[point(p) for p in t] for t in record["triangles"]]
    return result


def merge_physics(parts):
    result = {
        "collision_queries": [],
        "physical_colliders": [],
        "physics_complete": True,
        "physics_unsupported": [],
    }
    for part in parts:
        for field in ("collision_queries", "physical_colliders", "physics_unsupported"):
            result[field].extend(part.get(field, []))
        result["physics_complete"] &= part.get("physics_complete", False)
    result["physics_unsupported"] = sorted(set(result["physics_unsupported"]))
    return result
