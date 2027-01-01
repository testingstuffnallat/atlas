#!/usr/bin/env python3
"""UV/material bindings for imported model geometry.

Shared by the base-planner, Aurora and structure model extractors, which
retain bindings beside their geometry. Only base colour/alpha is
previewed; game-specific animated shaders are not run.
"""

import hashlib, json
from pathlib import Path


def material_bindings(assets, links, surface, model, bykey=None):
    if bykey is None:
        bykey = {(src, ident): (kind, path) for ident, _, kind, src, path in assets}

    def resolve(src, pointer, kind):
        if not pointer:
            return None, None
        target = (
            src
            if not pointer.get("m_FileID")
            else links.get((src, pointer["m_FileID"]))
        )
        value = bykey.get((target, pointer.get("m_PathID")))
        if value and value[0] == kind and value[1]:
            from extract_encyclopedia_prefabs import json_file

            return json_file(value[1]), target
        return None, None

    materials = []
    keys = {}
    uv = []
    batches = []
    unresolved = False
    for face in surface:
        # Compact entries are (material, source, flat uv rows) for a whole
        # submesh run; dict entries are one triangle (Aurora, previews).
        if isinstance(face, tuple):
            pointer, face_source, uv_rows = face
        else:
            pointer, face_source, uv_rows = face["material"], face["source"], face["uv"]
        if pointer and pointer.get("m_PathID"):
            key = (face_source, pointer.get("m_FileID", 0), pointer["m_PathID"])
        else:
            key = (face_source, json.dumps(pointer, sort_keys=True))
        if key not in keys:
            doc, source = resolve(face_source, pointer, "Material")
            material = {"color": [1.0, 1.0, 1.0, 1.0]}
            if not doc:
                # A missing/null material slot is unresolved, not a
                # silently white opaque surface: consumers expand
                # dependencies and retry, then fail loudly.
                unresolved = True
            if doc:
                from model_materials import render_state

                material.update(render_state(doc))
                material.update(
                    material_source=source, material_id=str(pointer["m_PathID"])
                )
                props = doc.get("m_SavedProperties", {})
                # Colour priority is by property name, not saved
                # order: a stale _BaseColor after _Color (or the
                # reverse) must not win by appearing last.
                colors = {r["Key"]: r["Value"] for r in props.get("m_Colors", [])}
                for name in ("_Color", "_BaseColor"):
                    if name in colors:
                        c = colors[name]
                        material["color"] = [
                            c.get(k, 1.0) for k in ("R", "G", "B", "A")
                        ]
                        break
                envs = {r["Key"]: r["Value"] for r in props.get("m_TexEnvs", [])}
                for name in ("_MainTex", "_MainTexture", "_BaseMap", "_DiffuseTex"):
                    env = envs.get(name, {})
                    tex = env.get("m_Texture", {})
                    if tex.get("m_PathID"):
                        texture_source = (
                            source
                            if not tex.get("m_FileID")
                            else links.get((source, tex["m_FileID"]), "")
                        )
                        if not texture_source:
                            # Recorded below with an empty source so
                            # dependency expansion can retry, but the
                            # binding is unresolved, never silently
                            # untextured.
                            unresolved = True
                        material.update(
                            texture_source=Path(texture_source).name,
                            texture_id=str(tex["m_PathID"]),
                            scale=[
                                env.get("m_Scale", {}).get(k, 1.0) for k in ("X", "Y")
                            ],
                            offset=[
                                env.get("m_Offset", {}).get(k, 0.0) for k in ("X", "Y")
                            ],
                        )
                        break
            keys[key] = len(materials)
            materials.append(material)
        mat = keys[key]
        start = len(uv)
        uv.extend(uv_rows)
        if batches and batches[-1]["material"] == mat:
            batches[-1]["count"] += len(uv_rows)
        else:
            batches.append({"start": start, "count": len(uv_rows), "material": mat})
    return {
        "schema_version": 1,
        "unresolved": unresolved,
        "mesh_sha256": hashlib.sha256(model.read_bytes()).hexdigest(),
        "uv": uv,
        "materials": materials,
        "batches": batches,
    }
