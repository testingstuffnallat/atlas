"""Retain material bindings while assembling planner parts, then import albedo.

The planner's model geometry remains the shared ATLAS3D1 format. UV coordinates
are authored per index corner, so merging parts never changes material seams or
requires duplicating model vertices. Game textures stay in the local dataset;
none are embedded in the application or its source.
"""

from __future__ import annotations
import concurrent.futures
import copy
import hashlib
import json
import shutil
import struct
import threading
from pathlib import Path
from fs_utils import ensure_dir


def planner_material(material):
    """Approximate native reflective glass with ordinary alpha compositing.

    UWE glass uses additive reflection passes; copying ONE/ONE into our simple
    lit-albedo shader adds full white even when the authored tint alpha is .1.
    Some newer glass also keeps a cutout flag while enabling alpha blend. This
    preview does not execute reflection/refraction or mask-shader code, so retain
    the original policy and use tint opacity for actual glass panes only. The
    same ONE/ONE blow-out applies to every alpha-blended material, so any
    alpha_mode 2 material authored additive is approximated the same way;
    other non-glass policies (decals, gratings, premultiplied blends) remain
    unchanged. Authored cull mode and tint alpha are preserved exactly; only
    the blend equation is approximated, with the source policy retained.
    """
    name = str(material.get("material_name", "")).lower()
    shader = str(material.get("shader_name", "")).lower()
    glass = (
        (
            ("glass" in name or "glass" in shader)
            and not any(
                excluded in name for excluded in ("waterfix", "frame", "decal")
            )
            and "waterfix" not in shader
        )
        or name.endswith("hatch_cover_02_alpha")
    ) and not material.get("hidden", False)
    additive = (
        material.get("alpha_mode") == 2
        and material.get("blend_src") == 1
        and material.get("blend_dst") == 1
    )
    if not glass and not additive:
        return material
    result = copy.deepcopy(material)
    fields = (
        "alpha_mode",
        "cutoff",
        "blend_src",
        "blend_dst",
        "depth_write",
        "premultiply",
        "cull_mode",
    )
    # An alpha-guard source_policy already records the authored
    # classification inputs; it wins over the post-guard policy
    # recorded here, which only adds fields the guard did not set.
    result["source_policy"] = {
        **{field: result[field] for field in fields if field in result},
        **(result.get("source_policy") or {}),
    }
    for field in ("authored_mode", "authored_enable_cutoff", "authored_cutoff"):
        result.pop(field, None)
    if not glass:
        result.update(
            blend_src=5,
            blend_dst=10,
            premultiply=False,
            preview_policy="Additive blend approximated as ordinary alpha compositing; native shader not executed",
        )
        return result
    result.update(
        alpha_mode=2,
        blend_src=5,
        blend_dst=10,
        depth_write=False,
        premultiply=False,
        preview_policy="Tint-opacity glass; native reflection/refraction shader not executed",
    )
    return result


def write_bindings(
    model: Path,
    appearance: dict,
    bundles=(),
    source_folder=None,
    mesh_sha256=None,
    _owned=False,
):
    """Store a private/intermediate companion with source-qualified texture IDs."""
    if not model.is_file() or not appearance:
        return
    # _owned callers hand over a fresh document whose nested rows are only
    # serialised here; deep-copying the UV table per combine was pure cost.
    doc = appearance if _owned else copy.deepcopy(appearance)
    if source_folder is not None:
        # Culling belongs to each authored material, rather than a global
        # double-sided override. Unity's 0/1/2 mean Off/Front/Back.
        from extract_encyclopedia_prefabs import index

        sources = {
            (source, str(ident)): path
            for ident, _, kind, source, path in index(source_folder)
            if kind == "Material" and path
        }
        for material in doc.get("materials", []):
            source = sources.get(
                (material.get("material_source"), str(material.get("material_id")))
            )
            if source:
                original = json.loads(source.read_text(encoding="utf-8-sig"))
                floats = {
                    row["Key"]: row["Value"]
                    for row in original.get("m_SavedProperties", {}).get("m_Floats", [])
                }
                value = int(floats.get("_MyCullVariable", floats.get("_Cull", 2)))
                if value not in (0, 1, 2):
                    raise ValueError("Unsupported planner material culling mode")
                material["cull_mode"] = value
    doc["bundles"] = sorted(set(bundles) | set(doc.get("bundles", [])))
    # material_bindings already hashed the model it just wrote; only hash
    # here when the caller did not supply that digest.
    doc["mesh_sha256"] = (
        mesh_sha256
        or doc.get("mesh_sha256")
        or hashlib.sha256(model.read_bytes()).hexdigest()
    )
    model.with_suffix(".materials.json").write_text(
        json.dumps(doc, separators=(",", ":")) + "\n", encoding="utf-8"
    )


_binding_cache = {}
_binding_lock = threading.Lock()


def _part_binding(source):
    """(index count, binding doc or None) for one part, cached.

    Covers and supports recur across assembled pieces; re-reading the
    geometry, re-hashing it and re-parsing its UV table per combine
    dominated assembly.  Keyed by both files' inode/size/mtime, so a
    rewritten part or binding is re-verified.  Cached docs are read-only:
    combine only extends lists with their rows.
    """
    binding = source.with_suffix(".materials.json")

    def key(path):
        try:
            stat = path.stat()
        except OSError:
            return None
        return (stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns)

    cache_key = (key(source), key(binding))
    with _binding_lock:
        hit = _binding_cache.get(cache_key)
    if hit is not None:
        return hit
    raw = source.read_bytes()
    if raw[:8] != b"ATLAS3D1" or len(raw) < 40:
        raise ValueError("Invalid planner part geometry")
    count = struct.unpack_from("<II", raw, 8)[1]
    doc = (
        json.loads(binding.read_text(encoding="utf-8-sig"))
        if binding.is_file()
        else None
    )
    if doc and doc.get("mesh_sha256") != hashlib.sha256(raw).hexdigest():
        raise ValueError(
            "Planner material binding does not match its model: " + str(source)
        )
    hit = (count, doc)
    with _binding_lock:
        if len(_binding_cache) >= 1024:
            _binding_cache.clear()
        _binding_cache[cache_key] = hit
    return hit


def combine_materials(parts, model: Path, model_sha256=None, model_count=None):
    """Merge the same ordered parts as geometry; transforms do not change UVs.

    Missing older bindings are retained explicitly as a neutral untextured
    material, rather than borrowing another object's texture or corrupting
    subsequent index ranges. A new import rebuilds the source bindings.
    """
    if not model.is_file():
        return
    uv = []
    materials = []
    batches = []
    bundles = set()
    offset = 0
    unresolved = False
    for source, _position, _yaw in parts:
        if not source or not source.is_file():
            continue
        count, doc = _part_binding(source)
        if doc:
            coords = doc.get("uv", [])
            if len(coords) != count:
                raise ValueError("Planner part UV count does not match geometry")
            base = len(materials)
            materials.extend(doc.get("materials", []))
            uv.extend(coords)
            for batch in doc.get("batches", []):
                start = int(batch["start"])
                size = int(batch["count"])
                material = int(batch["material"])
                if (
                    start < 0
                    or size <= 0
                    or start + size > count
                    or start % 3
                    or size % 3
                    or not 0 <= material < len(doc.get("materials", []))
                ):
                    raise ValueError("Invalid planner material range")
                batches.append(
                    dict(start=offset + start, count=size, material=base + material)
                )
            bundles.update(doc.get("bundles", []))
            unresolved |= bool(doc.get("unresolved"))
        else:
            material = len(materials)
            materials.append(dict(color=[1.0, 1.0, 1.0, 1.0], alpha_mode=0))
            batches.append(dict(start=offset, count=count, material=material))
            uv.extend([[0.0, 0.0]] * count)
            unresolved = True
        offset += count
    expected = (
        model_count
        if model_count is not None
        else struct.unpack_from("<II", model.read_bytes(), 8)[1]
    )
    if offset != expected:
        raise ValueError("Combined planner material ranges do not match geometry")
    write_bindings(
        model,
        dict(
            schema_version=1,
            uv=uv,
            materials=materials,
            batches=batches,
            unresolved=unresolved,
        ),
        bundles,
        mesh_sha256=model_sha256,
        _owned=True,
    )


def export_textures(args, output: Path, work: Path, workers=4):
    """Decode each requested local texture once and publish renderer descriptors.

    The map renderer already consumes this material schema. Planner descriptors
    live beside their textures under base-planner-models/textures/<mesh stem>.json.
    A missing referenced texture is an import failure, not a silently white
    replacement, because that would hide alpha-mask and glass errors.
    """
    from game_layout import bundle_dir
    from model_bundle_cache import TextureCache, shared_model_cache

    model_root = output / "base-planner-models"
    texture_root = model_root / "textures"
    ensure_dir(texture_root, parents=True, exist_ok=True)
    workers = max(1, workers)

    def load_doc(path):
        model = path.with_name(path.name.removesuffix(".materials.json") + ".bin")
        if not model.is_file():
            return None
        doc = json.loads(path.read_text(encoding="utf-8-sig"))
        if doc.get("unresolved"):
            raise ValueError(
                "Unresolved planner material references; rebuild source bindings: "
                + str(model)
            )
        if doc.get("mesh_sha256") != hashlib.sha256(model.read_bytes()).hexdigest():
            raise ValueError(
                "Planner material binding does not match model: " + str(model)
            )
        return model, doc

    paths = sorted(model_root.rglob("*.materials.json"))
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        docs = [doc for doc in pool.map(load_doc, paths) if doc is not None]
    bundles = set()
    ids = set()
    for _model, doc in docs:
        bundles.update(doc.get("bundles", []))
        ids.update(
            str(m["texture_id"])
            for m in doc.get("materials", [])
            if m.get("texture_id")
        )
    shared = shared_model_cache(getattr(args, "model_cache", None))
    cache = TextureCache(
        shared / "textures" if shared else work / "texture-batches",
        bundle_dir(args.game),
        args.assetstudio,
        args.dotnet,
        args.game / "Managed",
        canonical=shared is not None,
    )
    cache.prepare(bundles, ids, workers=workers)
    # Recover descriptive culling metadata from existing cached material dumps
    # too, so texture-only refreshes do not require another geometry import.
    source_materials = {}
    from extract_encyclopedia_prefabs import index, json_file

    for folder in [
        *(work / "views").glob("*"),
        *(work / "constructable-views").glob("*/*"),
    ]:
        if not (folder / "asset-index.json").is_file():
            continue
        for ident, _, kind, source, path in index(folder):
            if kind == "Material" and path:
                source_materials[(source, str(ident))] = path

    # Resolve every referenced texture once, then hash/copy the unique
    # images in parallel; descriptors are written in parallel below.
    images = {}
    for _model, doc in docs:
        for material in doc.get("materials", []):
            ident = material.get("texture_id")
            if not ident:
                continue
            key = (str(ident), material.get("texture_source"))
            if key not in images:
                image = cache.find(*key)
                if image is None:
                    raise ValueError(
                        "Cannot resolve planner texture "
                        + str(ident)
                        + " from "
                        + str(material.get("texture_source"))
                    )
                images[key] = image

    def copy_image(image):
        name = hashlib.sha256(image.read_bytes()).hexdigest() + ".png"
        target = texture_root / name
        if not target.is_file():
            shutil.copy2(image, target)
        return name

    unique_images = sorted({str(image): image for image in images.values()}.items())
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        names = list(pool.map(lambda item: copy_image(item[1]), unique_images))
    copied = {path: name for (path, _image), name in zip(unique_images, names)}
    texture_count = len(copied)

    cull_cache = {}
    cull_lock = threading.Lock()

    def cull_mode(original):
        with cull_lock:
            hit = cull_cache.get(original)
        if hit is None:
            floats = {
                row["Key"]: row["Value"]
                for row in json_file(original)
                .get("m_SavedProperties", {})
                .get("m_Floats", [])
            }
            hit = int(floats.get("_MyCullVariable", floats.get("_Cull", 2)))
            if hit not in (0, 1, 2):
                raise ValueError("Unsupported planner material culling mode")
            with cull_lock:
                cull_cache[original] = hit
        return hit

    from model_materials import AlphaSampler, guard_alpha_classification

    sampler = AlphaSampler()

    def write_doc(item):
        model, doc = item
        for material in doc.get("materials", []):
            original = source_materials.get(
                (material.get("material_source"), str(material.get("material_id")))
            )
            if original:
                material["cull_mode"] = cull_mode(original)
            ident = material.get("texture_id")
            if ident:
                image = images[(str(ident), material.get("texture_source"))]
                material["texture"] = copied[str(image)]
        # A stale cutout/blend classification must not discard a
        # whole batch (the hollow scanner-room fabricator); judge
        # each batch against its sampled texture alpha first, then
        # apply the glass/additive preview approximation.
        guard_alpha_classification(
            doc,
            lambda material: (
                images.get(
                    (str(material["texture_id"]), material.get("texture_source"))
                )
                if material.get("texture_id")
                else None
            ),
            sampler,
        )
        doc["materials"] = [
            planner_material(material) for material in doc.get("materials", [])
        ]
        # Bundle names/native asset IDs are useful in private import work, but
        # only the visual material state belongs in the renderer descriptor.
        doc.pop("bundles", None)
        for material in doc.get("materials", []):
            for field in (
                "texture_source",
                "texture_id",
                "material_source",
                "material_id",
                "authored_mode",
                "authored_enable_cutoff",
                "authored_cutoff",
            ):
                material.pop(field, None)
        (texture_root / (model.stem + ".json")).write_text(
            json.dumps(doc, separators=(",", ":")) + "\n", encoding="utf-8"
        )

    completed = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        futures = [pool.submit(write_doc, item) for item in docs]
        for future in concurrent.futures.as_completed(futures):
            future.result()
            completed += 1
            print(
                json.dumps(
                    dict(
                        event="base-planner-texture",
                        completed=completed,
                        total=len(docs),
                    )
                ),
                flush=True,
            )
    print(
        json.dumps(
            dict(
                event="base-planner-textures", models=len(docs), textures=texture_count
            )
        ),
        flush=True,
    )
    return dict(models=len(docs), textures=texture_count)
