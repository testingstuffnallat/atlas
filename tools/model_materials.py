"""Read authored material render state without treating smoothness as opacity."""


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
        material_version=4,
        material_name=doc.get("m_Name", ""),
        shader_name=doc.get("m_Shader", {}).get("Name", ""),
        hidden=technical_surface(
            doc.get("m_Name", ""), doc.get("m_Shader", {}).get("Name", "")
        ),
    )


def technical_surface(name, shader=""):
    """Colourless occlusion/shadow passes and fake light volumes are not surfaces."""
    name = name.lower()
    shader = shader.lower()
    return (
        name == "depthonly"
        or name.startswith("x_atmolight_")
        or "shadowcaster" in name
        or "depthonly" in shader
        or "fakevolumetriclight" in shader
    )
