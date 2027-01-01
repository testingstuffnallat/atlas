"""Read authored material render state without treating smoothness as opacity."""

import copy
import threading

# The planner/aurora shaders discard blended fragments below this
# alpha, so a blended batch whose sampled alpha never exceeds it
# renders nothing at all.
NEAR_ZERO_ALPHA = 0.001

_AUTHORED_FIELDS = ("authored_mode", "authored_enable_cutoff", "authored_cutoff")
_POLICY_FIELDS = (
    "alpha_mode",
    "cutoff",
    "blend_src",
    "blend_dst",
    "depth_write",
    "premultiply",
    "cull_mode",
)


def render_state(doc):
    props = doc.get("m_SavedProperties", {})
    floats = {p["Key"]: p["Value"] for p in props.get("m_Floats", [])}
    src = int(floats.get("_SrcBlend", 1))
    dst = int(floats.get("_DstBlend", 0))
    # _Mode is authoritative when authored (0 opaque, 1 cutout,
    # 2 fade, 3 transparent): stale _EnableCutOff/blend factors
    # saved by an earlier mode must not reclassify the material.
    # Only materials without a recognised _Mode fall back to the
    # cutout flag and blend factors.
    mode = int(floats["_Mode"]) if "_Mode" in floats else None
    if mode in (0, 1, 2, 3):
        alpha_mode = 1 if mode == 1 else 2 if mode in (2, 3) else 0
    elif floats.get("_EnableCutOff", 0):
        alpha_mode = 1
    elif dst != 0 or src != 1:
        alpha_mode = 2
    else:
        alpha_mode = 0
    blended = alpha_mode == 2
    cull = int(floats.get("_MyCullVariable", floats.get("_Cull", 2)))
    return dict(
        # Unity CullMode: 0 off, 1 front, 2 back (the shader default
        # when the material does not author _Cull). Without this the
        # planner drew reverse interior polygons two-sided, plugging
        # window openings with the frame's back faces.
        cull_mode=cull if cull in (0, 1, 2) else 2,
        alpha_mode=alpha_mode,
        cutoff=float(floats.get("_Cutoff", 0.5)),
        blend_src=src,
        blend_dst=dst,
        depth_write=bool(floats.get("_ZWrite", not blended)),
        premultiply=bool(blended and src == 1 and dst == 10),
        # Authored classification inputs, retained only so the
        # alpha guard can record them in source_policy when it
        # reclassifies a batch; None means the property is absent
        # from the saved material (the stale-flag hole: no _Mode
        # with _EnableCutOff left at 1). The guard strips these
        # before any descriptor is emitted.
        authored_mode=mode,
        authored_enable_cutoff=(
            float(floats["_EnableCutOff"]) if "_EnableCutOff" in floats else None
        ),
        authored_cutoff=(
            float(floats["_Cutoff"]) if "_Cutoff" in floats else None
        ),
        material_version=5,
        material_name=doc.get("m_Name", ""),
        shader_name=doc.get("m_Shader", {}).get("Name", ""),
        hidden=technical_surface(
            doc.get("m_Name", ""), doc.get("m_Shader", {}).get("Name", "")
        ),
    )


def technical_surface(name, shader="", go_name=""):
    """FX, occlusion/shadow passes and fake light volumes are not surfaces.

    The game prefixes effect materials and their renderer GameObjects
    with ``x_`` (fog volumes, light cones, glow shells); authored as
    additive/animated FX, they render as solid blobs in a static model
    if kept. The rule is the prefix generally, on either the material
    or the renderer GameObject name, not a list of known FX names.
    """
    name = str(name or "").lower()
    shader = str(shader or "").lower()
    go_name = str(go_name or "").lower()
    return (
        name.startswith("x_")
        or go_name.startswith("x_")
        or name == "depthonly"
        or "shadowcaster" in name
        or "depthonly" in shader
        or "fakevolumetriclight" in shader
    )


def _preview_glass(material):
    """Same glass identification as the planner preview policy."""
    name = str(material.get("material_name", "")).lower()
    shader = str(material.get("shader_name", "")).lower()
    return (
        (
            ("glass" in name or "glass" in shader)
            and not any(
                excluded in name for excluded in ("waterfix", "frame", "decal")
            )
            and "waterfix" not in shader
        )
        or name.endswith("hatch_cover_02_alpha")
    ) and not material.get("hidden", False)


def _animated_volume(material):
    """Flood/fog/water volumes are near-invisible by design, not surfaces."""
    name = str(material.get("material_name", "")).lower()
    shader = str(material.get("shader_name", "")).lower()
    return any(
        marker in name or marker in shader
        for marker in (
            "waterfix",
            "fogvolume",
            "waterplane",
            "waterfog",
            "underflood",
        )
    )


class AlphaSampler:
    """Decoded texture alpha channels shared across descriptor writers.

    One sampler serves a whole texture export: the same atlas texture
    backs many models, and descriptor writing runs on a thread pool.
    The cache is byte-bounded (atlas alpha channels are megabytes
    each); evicted textures simply decode again.
    """

    def __init__(self, limit_bytes=128 * 1024 * 1024):
        self.limit_bytes = limit_bytes
        self.cache = {}
        self.cache_bytes = 0
        self.lock = threading.Lock()

    def _alpha(self, path):
        key = str(path)
        with self.lock:
            hit = self.cache.get(key)
        if hit is not None:
            return hit
        import numpy as np
        from PIL import Image

        with Image.open(path) as image:
            alpha = np.asarray(image.convert("RGBA"))[:, :, 3].copy()
        with self.lock:
            hit = self.cache.get(key)
            if hit is not None:
                return hit
            if alpha.nbytes <= self.limit_bytes:
                while self.cache_bytes + alpha.nbytes > self.limit_bytes:
                    evicted = self.cache.pop(next(iter(self.cache)))
                    self.cache_bytes -= evicted.nbytes
                self.cache[key] = alpha
                self.cache_bytes += alpha.nbytes
        return alpha

    def max_alpha(self, path, uv, scale=(1.0, 1.0), offset=(0.0, 0.0)):
        """Largest texture alpha at the given UVs, or None if unsampleable."""
        import numpy as np

        coords = np.asarray(uv, dtype=np.float64).reshape(-1, 2)
        coords = coords[np.isfinite(coords).all(axis=1)]
        if not len(coords):
            return None
        scale = np.asarray(scale, dtype=np.float64).reshape(2)
        offset = np.asarray(offset, dtype=np.float64).reshape(2)
        if not (np.isfinite(scale).all() and np.isfinite(offset).all()):
            return None
        coords = coords * scale + offset
        alpha = self._alpha(path)
        height, width = alpha.shape
        frac = coords - np.floor(coords)
        u = np.minimum((frac[:, 0] * width).astype(np.int64), width - 1)
        # UV v=0 is the texture bottom; image rows run top-down.
        v = np.minimum(((1.0 - frac[:, 1]) * height).astype(np.int64), height - 1)
        return float(alpha[v, u].max()) / 255.0


def _reclassified_mode(material, max_alpha):
    """Opaque/blended from the authored blend equation, never discarding."""
    if _preview_glass(material):
        # Glass panes preview by tint opacity; an opaque pane would
        # plug the opening the glass is meant to leave see-through.
        return 2
    try:
        src = int(material.get("blend_src", 1))
        dst = int(material.get("blend_dst", 0))
    except (TypeError, ValueError):
        src, dst = 1, 0
    if (src, dst) == (1, 1):
        # Additive: RGB drives the result, alpha is not opacity.
        # Making it opaque would turn a hologram into a solid block.
        return 2
    if dst != 0 or src != 1:
        # Authored blending only helps if some sampled fragment
        # actually survives the near-zero discard.
        return 2 if max_alpha > NEAR_ZERO_ALPHA else 0
    return 0


def guard_alpha_classification(doc, texture_image, sampler=None):
    """Never emit a classification that discards every sampled fragment.

    A material saved without _Mode but with a stale _EnableCutOff=1
    classifies as cutout; when its texture alpha (often smoothness,
    not opacity) never reaches the cutoff at the batch's UVs, the
    whole batch is discarded and the model renders hollow. The same
    hole exists for blended batches whose sampled alpha is near
    zero. Sample texture alpha at each batch's UVs times colour
    alpha: if the maximum cannot survive the authored cutoff (or
    the blended near-zero discard), reclassify that batch opaque or
    blended per its authored blend equation, recording the authored
    _Mode/_EnableCutOff/_Cutoff in source_policy. A genuine decal
    has sampled alpha at or above the cutoff somewhere in its batch
    and is preserved exactly. Batches sharing a material are judged
    separately: a reclassified batch gets a cloned material, so a
    decal batch keeps the authored policy.

    ``texture_image(material)`` returns the decoded texture path for
    a material, or None for an untextured material (texture alpha
    is then 1, so colour alpha alone decides). Returns the number
    of batches reclassified.
    """
    materials = doc.get("materials") or []
    batches = doc.get("batches") or []
    uv = doc.get("uv")
    sampler = sampler or AlphaSampler()
    # Authored inputs are importer provenance, not renderer state.
    authored = [
        {field: material.pop(field) for field in _AUTHORED_FIELDS if field in material}
        for material in materials
    ]
    clones = {}
    changed = 0
    for batch in batches:
        index = batch.get("material")
        if not isinstance(index, int) or not 0 <= index < len(authored):
            continue
        material = materials[index]
        mode = material.get("alpha_mode", 0)
        if mode not in (1, 2) or material.get("hidden"):
            continue
        if _animated_volume(material):
            continue
        if mode == 2 and _preview_glass(material):
            # Tint-opacity glass: texture alpha is not its opacity.
            continue
        color = material.get("color") or [1.0, 1.0, 1.0, 1.0]
        try:
            color_alpha = float(color[3]) if len(color) > 3 else 1.0
        except (TypeError, ValueError):
            continue
        image = texture_image(material) if texture_image else None
        if image is not None:
            if uv is None:
                continue
            try:
                start = int(batch["start"])
                count = int(batch["count"])
            except (KeyError, TypeError, ValueError):
                continue
            if start < 0 or count <= 0:
                continue
            sampled = sampler.max_alpha(
                image,
                uv[start : start + count],
                material.get("scale", (1.0, 1.0)),
                material.get("offset", (0.0, 0.0)),
            )
            if sampled is None:
                continue
            max_alpha = sampled * color_alpha
        else:
            max_alpha = color_alpha
        try:
            cutoff = float(material.get("cutoff", 0.5))
        except (TypeError, ValueError):
            cutoff = 0.5
        discards = max_alpha < cutoff if mode == 1 else max_alpha <= NEAR_ZERO_ALPHA
        if not discards:
            continue
        new_mode = _reclassified_mode(material, max_alpha)
        if new_mode == mode:
            continue
        key = (index, new_mode)
        if key not in clones:
            clone = copy.deepcopy(material)
            source = dict(clone.get("source_policy") or {})
            for field in _POLICY_FIELDS:
                if field in clone:
                    source[field] = clone[field]
            inputs = authored[index]
            if "authored_mode" in inputs:
                source["_Mode"] = inputs["authored_mode"]
            if "authored_enable_cutoff" in inputs:
                source["_EnableCutOff"] = inputs["authored_enable_cutoff"]
            if "authored_cutoff" in inputs:
                source["_Cutoff"] = inputs["authored_cutoff"]
            source["sampled_alpha_max"] = max_alpha
            clone["source_policy"] = source
            clone["alpha_mode"] = new_mode
            if new_mode == 0:
                clone["depth_write"] = True
                clone["premultiply"] = False
            else:
                clone["premultiply"] = bool(
                    clone.get("blend_src") == 1 and clone.get("blend_dst") == 10
                )
            clone["preview_policy"] = (
                "Alpha classification reclassified at import: the authored "
                "policy discards every sampled fragment in this batch; "
                "native shader not executed"
            )
            clones[key] = len(materials)
            materials.append(clone)
        else:
            source = materials[clones[key]]["source_policy"]
            source["sampled_alpha_max"] = min(
                source["sampled_alpha_max"], max_alpha
            )
        batch["material"] = clones[key]
        changed += 1
    doc["materials"] = materials
    return changed
