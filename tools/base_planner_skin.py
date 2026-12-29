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
    """Return renderer-ID -> posed root-local vertices; leave rigid meshes alone."""
    root, source = root_override
    rows = [row for row in index(folder) if row[3] == source and row[4]]
    transforms = {}
    go_transform = {}
    skinned = []
    for ident, _name, kind, _src, path in rows:
        if kind not in ("Transform", "SkinnedMeshRenderer"):
            continue
        doc = json_file(path)
        if kind == "Transform":
            transforms[ident] = doc
            go_transform[int(doc["m_GameObject"]["m_PathID"])] = ident
        elif not doc.get("m_Bones"):
            skinned.append(doc)
    if not skinned:
        return {}
    root_tid = go_transform.get(root)
    if root_tid is None:
        return {}

    def descendant(renderer):
        tid = go_transform.get(int(renderer["m_GameObject"]["m_PathID"]))
        seen = set()
        while tid in transforms and tid not in seen:
            if tid == root_tid:
                return True
            seen.add(tid)
            tid = int(transforms[tid]["m_Father"]["m_PathID"])
        return False

    skinned = [renderer for renderer in skinned if descendant(renderer)]
    if not skinned:
        return {}
    # The view references the shared model batch's original source dump. Its
    # neighboring bundles directory retains AssetStudio-compatible staged bytes.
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
    records = json_file(output).get(source, {})
    animators = {
        int(row["game_object"]): row
        for row in records.values()
        if row.get("kind") == "Animator"
        and row.get("avatar")
        and row.get("game_object")
    }
    worlds = {root_tid: np.eye(4)}

    def world(tid, seen=None):
        if tid in worlds:
            return worlds[tid]
        seen = set() if seen is None else seen
        if tid not in transforms or tid in seen:
            return None
        seen.add(tid)
        doc = transforms[tid]
        if doc["m_Father"].get("m_FileID", 0):
            return None
        parent = world(int(doc["m_Father"]["m_PathID"]), seen)
        if parent is None:
            return None
        worlds[tid] = parent @ np.asarray(
            matrix(doc["m_LocalPosition"], doc["m_LocalRotation"], doc["m_LocalScale"])
        )
        return worlds[tid]

    mesh_index = json_file(folder / "mesh-index.json")
    result = {}
    avatar_cache = {}
    palette_cache = {}
    for renderer in skinned:
        rid = str(renderer["m_PathID"])
        pointer = renderer["m_Mesh"]
        target = (
            source
            if not pointer.get("m_FileID", 0)
            else (links or {}).get((source, pointer["m_FileID"]))
        )
        # This source reader intentionally does not guess cross-bundle avatars.
        if target != source:
            continue
        mesh = records.get(str(pointer["m_PathID"]), {})
        if not mesh.get("bind_pose") or not mesh.get("skin"):
            continue
        tid = go_transform.get(int(renderer["m_GameObject"]["m_PathID"]))
        renderer_tid = tid
        animator = None
        while tid in transforms:
            go = int(transforms[tid]["m_GameObject"]["m_PathID"])
            if go in animators:
                animator = animators[go]
                break
            tid = int(transforms[tid]["m_Father"]["m_PathID"])
        if animator is None:
            continue
        avatar_pointer = animator["avatar"]
        if avatar_pointer.get("file_id", 0):
            raise ValueError("Cross-bundle optimized Avatar is unsupported")
        avatar_key = avatar_pointer["path_id"]
        by_hash = avatar_cache.get(avatar_key)
        if by_hash is None:
            avatar = records.get(avatar_key, {}).get("skeleton")
            if not avatar:
                raise ValueError("Optimized skin Avatar skeleton is missing")
            nodes = avatar["m_AvatarSkeleton"]["m_Node"]
            ids = avatar["m_AvatarSkeleton"]["m_ID"]
            poses = avatar["m_DefaultPose"]["m_X"]
            if not (len(nodes) == len(ids) == len(poses)):
                raise ValueError("Invalid optimized Avatar hierarchy")
            pose_world = []
            for i, (node, pose) in enumerate(zip(nodes, poses)):
                local = np.asarray(matrix(pose["t"], pose["q"], pose["s"]))
                parent = node["m_ParentId"]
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
        animator_world = world(tid)
        if animator_world is None:
            raise ValueError("Optimized skin Animator is outside imported root")
        posed = posed @ animator_world.T
        empty = np.abs(weights.sum(axis=1)) < 1e-8
        if empty.any():
            rigid = world(renderer_tid)
            if rigid is None:
                raise ValueError("Optimized renderer transform is outside root")
            posed[empty] = vertices[empty] @ rigid.T
        if not np.isfinite(posed).all() or np.abs(posed[:, :3]).max() > 10000:
            raise ValueError("Invalid optimized skin geometry")
        result[rid] = posed[:, :3].tolist()
    return result
