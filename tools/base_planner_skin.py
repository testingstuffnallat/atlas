"""Bake optimized static base skins from their imported Avatar default skeleton.

Unity can strip SkinnedMeshRenderer bone references after optimizing an Animator.
Those vertices are still bind-pose mesh data. Applying the renderer transform as
if they were a rigid mesh moves the moonpool antenna and mechanism away from the
base. Resolve source-qualified bone hashes through the Avatar default hierarchy,
apply inverse bind poses, then place the result using the Animator transform.
This is a static default pose, not execution of the game's animation controller.
"""

from __future__ import annotations
import hashlib, json, os, subprocess, threading
from pathlib import Path
import numpy as np

_probe_hash_cache = {}
_probe_hash_lock = threading.Lock()


def _probe_sha256(path):
    stat = path.stat()
    key = (str(path), stat.st_size, stat.st_mtime_ns)
    with _probe_hash_lock:
        hit = _probe_hash_cache.get(key)
    if hit is None:
        hit = hashlib.sha256(path.read_bytes()).hexdigest()
        with _probe_hash_lock:
            _probe_hash_cache.clear()
            _probe_hash_cache[key] = hit
    return hit
from extract_encyclopedia_prefabs import _parsed_obj, index, json_file, matrix
from fs_utils import ensure_dir, normalize_command, normalize_env, run_child


def prepare_skin(args, folder: Path, root_override, links=None):
    """Return posed root-local vertices per skinned renderer instance.

    Keys are ``source|renderer PathID|instance_key`` so a skinned
    prefab spawned twice poses per instance; build_model looks the
    same key up. Plain PrefabSpawn separate roots are walked like
    authored children, so an optimized skin inside a spawned prefab
    (or under an Animator above the spawn edge) is baked instead of
    falling back to rigid bind-pose geometry. Rigid meshes are left
    alone.
    """
    from extract_encyclopedia_prefabs import PrefabHierarchy

    root, source = root_override
    assets = index(folder)
    rows = [row for row in assets if row[3] == source and row[4]]
    state_path = folder / "render-state.json"
    state = json_file(state_path) if state_path.is_file() else {}
    hierarchy = PrefabHierarchy(
        assets,
        links,
        kinds=("Transform", "RectTransform", "GameObject", "SkinnedMeshRenderer"),
        mono_behaviours="spawn",
        state=state if isinstance(state, dict) else {},
        root_source=source,
    )
    hierarchy.load_source(source)
    if (source, root) not in hierarchy.go_transform:
        return {}
    # (renderer document, node) per reachable optimized-skin instance.
    skinned = []
    for node in hierarchy.walk((source, root), np.eye(4).tolist()):
        for _asset_index, kind, document in hierarchy.components.get(
            node["go"], []
        ):
            if kind == "SkinnedMeshRenderer" and not document.get("m_Bones"):
                skinned.append((document, node))
    if not skinned:
        return {}
    # The view references the shared model batch's original source dump. Its
    # neighboring bundles directory retains AssetStudio-compatible staged bytes.
    if not rows:
        raise ValueError("Cannot locate staged bundle for optimized skin")
    primary_path = next(path for _, _, _, _, path in rows)
    dump = next((p for p in primary_path.parents if p.name == "dump"), None)
    if dump is None:
        raise ValueError("Cannot locate staged bundle for optimized skin")
    bundle_name = primary_path.parent.parent.name.removesuffix("_export")
    staged = dump.parent / "bundles" / bundle_name
    if not staged.is_file():
        raise ValueError("Missing staged optimized-skin source " + bundle_name)
    signature = hashlib.sha256(
        json.dumps(
            [
                1,
                staged.name,
                staged.stat().st_size,
                staged.stat().st_mtime_ns,
                _probe_sha256(args.schema_probe),
            ]
        ).encode()
    ).hexdigest()
    output = dump.parent / "skin-states" / (signature + ".json")
    ensure_dir(output.parent, exist_ok=True)
    if not output.is_file():
        with (output.parent / "read.log").open("a", encoding="utf-8") as log:
            run_child(
                normalize_command([
                    str(args.dotnet),
                    str(args.schema_probe),
                    "--model-skin-state",
                    str(args.assetstudio.parent / "AssetStudio.dll"),
                    str(output),
                    str(staged),
                ]),
                check=True, retry_transient=True, logger=lambda m: print(m, flush=True),
                env=normalize_env(dict(os.environ, DOTNET_ROLL_FORWARD="Major")),
                stdout=log,
                stderr=log,
            )
    # One staged bundle can hold several serialized sources, including
    # a spawned prefab's; records are source-qualified like every
    # other identity. A spawned source in another bundle has no
    # records here and its skin stays rigid rather than guessed.
    document = json_file(output)
    records_by_source = {
        loaded: document.get(loaded, {})
        for loaded in hierarchy.loaded_sources
        if isinstance(document, dict)
    }
    animators = {}
    for animator_source, records in records_by_source.items():
        for row in records.values():
            if (
                row.get("kind") == "Animator"
                and row.get("avatar")
                and row.get("game_object")
            ):
                animators[(animator_source, int(row["game_object"]))] = row

    mesh_index = json_file(folder / "mesh-index.json")
    result = {}
    avatar_cache = {}
    palette_cache = {}
    for renderer, node in skinned:
        go = node["go"]
        rid = str(renderer["m_PathID"])
        pointer = renderer["m_Mesh"]
        target = (
            go[0]
            if not pointer.get("m_FileID", 0)
            else (links or {}).get((go[0], pointer["m_FileID"]))
        )
        mesh = records_by_source.get(target, {}).get(
            str(pointer["m_PathID"]), {}
        )
        if not mesh.get("bind_pose") or not mesh.get("skin"):
            continue
        animator = None
        animator_world = None
        for ancestor, ancestor_world in zip(
            reversed(node["family"]), reversed(node["family_worlds"])
        ):
            if ancestor in animators:
                animator = animators[ancestor]
                animator_source = ancestor[0]
                animator_world = np.asarray(ancestor_world, dtype=float)
                break
        if animator is None:
            continue
        avatar_pointer = animator["avatar"]
        if avatar_pointer.get("file_id", 0):
            raise ValueError("Cross-bundle optimized Avatar is unsupported")
        avatar_key = (animator_source, avatar_pointer["path_id"])
        by_hash = avatar_cache.get(avatar_key)
        if by_hash is None:
            avatar = (
                records_by_source.get(animator_source, {})
                .get(avatar_pointer["path_id"], {})
                .get("skeleton")
            )
            if not avatar:
                raise ValueError("Optimized skin Avatar skeleton is missing")
            nodes = avatar["m_AvatarSkeleton"]["m_Node"]
            ids = avatar["m_AvatarSkeleton"]["m_ID"]
            poses = avatar["m_DefaultPose"]["m_X"]
            if not (len(nodes) == len(ids) == len(poses)):
                raise ValueError("Invalid optimized Avatar hierarchy")
            pose_world = []
            for i, (avatar_node, pose) in enumerate(zip(nodes, poses)):
                local = np.asarray(matrix(pose["t"], pose["q"], pose["s"]))
                parent = avatar_node["m_ParentId"]
                if parent >= i or parent < -1:
                    raise ValueError("Unsupported optimized Avatar parent ordering")
                pose_world.append(
                    local if parent < 0 else pose_world[parent] @ local
                )
            by_hash = dict(zip(ids, pose_world))
            avatar_cache[avatar_key] = by_hash
        hashes = mesh.get("bone_hashes", [])
        if len(hashes) != len(mesh["bind_pose"]) or any(
            h not in by_hash for h in hashes
        ):
            raise ValueError("Optimized skin bone hashes do not resolve in Avatar")
        palette_key = (avatar_key, tuple(hashes), id(mesh["bind_pose"]))
        palette = palette_cache.get(palette_key)
        if palette is None:
            # AssetStudio Matrix4x4 fields expose serialized inverse-bind rows
            # in transposed form relative to the column-vector matrix helper.
            palette = np.asarray(
                [
                    by_hash[h] @ np.asarray(bind).reshape(4, 4).T
                    for h, bind in zip(hashes, mesh["bind_pose"])
                ]
            )
            palette_cache[palette_key] = palette
        obj = Path(mesh_index.get(str(target) + "|" + str(pointer["m_PathID"]), ""))
        # _parsed_obj already restored Unity X and is shared with build_model.
        points, _uvs, _groups = _parsed_obj(obj)
        if len(points) != mesh["vertex_count"] or len(points) != len(mesh["skin"]):
            raise ValueError("Optimized skin vertex/weight mismatch")
        vertices = np.hstack([points, np.ones((len(points), 1))])
        posed = np.zeros_like(vertices)
        weights = np.asarray([row["weight"] for row in mesh["skin"]])
        bones = np.asarray([row["bone_index"] for row in mesh["skin"]], dtype=int)
        if (
            np.any(bones < 0)
            or np.any(bones >= len(palette))
            or not np.isfinite(weights).all()
        ):
            raise ValueError("Invalid optimized skin weights")
        for slot in range(weights.shape[1]):
            posed += weights[:, slot, None] * np.einsum(
                "nij,nj->ni", palette[bones[:, slot]], vertices
            )
        posed = posed @ animator_world.T
        empty = np.abs(weights.sum(axis=1)) < 1e-8
        if empty.any():
            rigid = np.asarray(node["world"], dtype=float)
            posed[empty] = vertices[empty] @ rigid.T
        if not np.isfinite(posed).all() or np.abs(posed[:, :3]).max() > 10000:
            raise ValueError("Invalid optimized skin geometry")
        result[f"{go[0]}|{rid}|{node['instance_key']!r}"] = posed[
            :, :3
        ].tolist()
    return result
