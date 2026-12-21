#!/usr/bin/env python3
"""Build every static fragment prefab variant from the selected game.

Fragment techs come from the planning scan routes (``is_fragment``) when
planning.json is available, otherwise from the imported catalog's Fragment
kind. Prefab candidates come from EntTechData via ``prefab_map``, plus any
placed world types carrying the same TechType, so a fragment variant the
EntTechData table does not name is still tried. Geometry is the shared
ATLAS3D1 format with source-qualified albedo textures beside it, exactly
like the structure/object model datasets; variants that cannot be built are
reported in the index instead of failing the whole section.
"""

import argparse, hashlib, json, re, shutil, struct
from pathlib import Path

from extract_encyclopedia_prefabs import (
    build_model,
    database,
    dependency_index,
    index,
    prefab_dependencies,
    prefab_map,
    prefab_root,
    source_links,
)
from fs_utils import ensure_dir
from game_layout import bundle_dir
from model_bundle_cache import BundleCache, TextureCache


def _read_json(path):
    path = Path(path)
    if not path.is_file():
        return None
    return json.loads(path.read_text(encoding="utf-8-sig"))


def fragment_techs(planning, metadata, catalog):
    """Ordered fragment tech records: planning scan routes, else catalog.

    Returns ``(records, source)`` where each record is
    ``{tech, name, unlocks}``. A planning document with no fragment scan
    routes (for example one imported before ``is_fragment`` existed) falls
    through to the catalog instead of selecting nothing.
    """
    metadata = metadata or {}
    catalog = catalog or {}
    types = metadata.get("types", []) if isinstance(metadata, dict) else []
    catalog_names = {}
    for entity in types:
        entry = catalog.get(entity.get("id"), {})
        if entity.get("tech") and entry.get("name"):
            catalog_names.setdefault(entity["tech"], entry["name"])
        elif entity.get("tech") and entity.get("name"):
            catalog_names.setdefault(entity["tech"], entity["name"])

    records = {}
    if isinstance(planning, dict):
        names = planning.get("names", {}) or {}
        for target, routes in (planning.get("blueprints", {}) or {}).items():
            for route in routes or []:
                if not isinstance(route, dict):
                    continue
                tech = route.get("tech")
                if (
                    route.get("kind") == "scan"
                    and route.get("is_fragment")
                    and tech
                    and tech != "None"
                ):
                    record = records.setdefault(
                        tech,
                        dict(
                            tech=tech,
                            name=names.get(tech) or catalog_names.get(tech) or tech,
                            unlocks=[],
                        ),
                    )
                    if target not in record["unlocks"]:
                        record["unlocks"].append(target)
        if records:
            return [records[tech] for tech in sorted(records)], "planning"

    for entity in types:
        entry = catalog.get(entity.get("id"), {})
        tech = entity.get("tech")
        if entry.get("kind") != "Fragment" or not tech or tech == "None":
            continue
        records.setdefault(
            tech,
            dict(
                tech=tech,
                name=entry.get("name") or entity.get("name") or tech,
                unlocks=[],
            ),
        )
    return [records[tech] for tech in sorted(records)], "catalog"


def candidate_records(tech, mapping, metadata):
    """Prefab candidates for one tech, EntTechData first, then world types."""
    records = []
    seen = set()

    def add(record):
        prefab = record.get("prefab")
        if not prefab:
            return
        key = (str(record.get("id") or ""), prefab)
        name = record.get("name") or Path(prefab).stem
        if key in seen:
            # EntTechData candidates carry no display name; a matching
            # placed world type may supply one for the same variant.
            for existing in records:
                if (existing["id"], existing["prefab"]) == key:
                    if existing["name"] == Path(prefab).stem:
                        existing["name"] = name
                    break
            return
        seen.add(key)
        records.append(
            dict(
                id=str(record.get("id") or ""),
                prefab=prefab,
                stem=record.get("stem") or Path(prefab).stem.lower(),
                name=name,
            )
        )

    for record in (mapping or {}).get(tech, []):
        add(record)
    types = (metadata or {}).get("types", []) if isinstance(metadata, dict) else []
    for entity in sorted(
        (e for e in types if e.get("tech") == tech),
        key=lambda e: (e.get("prefab", "").lower(), str(e.get("id", ""))),
    ):
        add(entity)
    return records


def mesh_name(tech, variant=None):
    """Relative mesh filename for a tech/variant; never a path."""
    stem = re.sub(r"[^A-Za-z0-9_-]+", "-", str(tech)).strip("-") or "fragment"
    if variant:
        suffix = re.sub(r"[^A-Za-z0-9_-]+", "-", str(variant)).strip("-")
        if suffix:
            stem += "--" + suffix
    return stem + ".bin"


def variant_key(candidate):
    """Stable identity for one prefab variant of a fragment tech."""
    identity = str(candidate.get("id") or "") + "\0" + str(candidate.get("prefab") or "")
    digest = hashlib.sha256(identity.encode()).hexdigest()[:8]
    stem = re.sub(
        r"[^A-Za-z0-9_-]+", "-", Path(str(candidate.get("prefab") or "")).stem
    ).strip("-")
    return (stem + "-" if stem else "") + digest


def attempt_variants(record, candidates, build_one):
    """Build every candidate variant; failures are kept per variant.

    ``build_one(candidate)`` returns a built-model dict or ``None`` when the
    prefab has no usable static mesh, and may raise ``ValueError`` for a
    candidate-specific problem. Returns ``(built, omitted)``.
    """
    built = []
    omitted = []
    if not candidates:
        return built, [
            dict(
                tech=record["tech"],
                name=record["name"],
                variant=None,
                prefab=None,
                class_id=None,
                reason="No prefab candidate from EntTechData or the world catalog",
            )
        ]
    for candidate in candidates:
        variant = candidate.get("name") or Path(candidate["prefab"]).stem
        try:
            model = build_one(candidate)
        except ValueError as error:
            model = None
            reason = str(error)
        else:
            reason = "No static renderer mesh recovered"
        if model is None:
            omitted.append(
                dict(
                    tech=record["tech"],
                    name=record["name"],
                    variant=variant,
                    prefab=candidate["prefab"],
                    class_id=candidate.get("id") or None,
                    reason=reason,
                )
            )
            continue
        model = dict(model)
        model.setdefault("variant", variant)
        model.setdefault("variant_key", variant_key(candidate))
        model.setdefault("prefab", candidate["prefab"])
        model.setdefault("class_id", candidate.get("id") or None)
        built.append(model)
    return built, omitted

def _mesh_header(path):
    raw = Path(path).read_bytes()[:40]
    if len(raw) < 40 or raw[:8] != b"ATLAS3D1":
        raise ValueError("Model is not ATLAS3D1 geometry")
    vertices, indices = struct.unpack_from("<II", raw, 8)
    bounds = list(struct.unpack_from("<6f", raw, 16))
    if not vertices or not indices or indices % 3:
        raise ValueError("Model geometry is empty")
    return vertices, indices // 3, bounds


def publish_models(built, omitted, output, texture_resolver):
    """Write meshes, texture sidecars/images and index.json into ``output``.

    ``built`` records carry tech/name/mesh (a path)/appearance; a record
    whose textures cannot all be resolved, or whose UV table does not match
    its geometry, moves to ``omitted`` instead of publishing a broken model.
    Stale files from an earlier import of this section are pruned.
    """
    output = Path(output)
    textures = output / "textures"
    ensure_dir(textures, parents=True, exist_ok=True)
    models = []
    omitted = list(omitted)
    used = {"index.json", "textures"}
    used_textures = set()
    tech_counts = {}
    for record in built:
        tech_counts[record["tech"]] = tech_counts.get(record["tech"], 0) + 1
    for record in sorted(
        built,
        key=lambda r: (
            r["tech"],
            str(r.get("variant") or "").lower(),
            str(r.get("prefab") or "").lower(),
            str(r.get("class_id") or ""),
        ),
    ):
        tech, name = record["tech"], record.get("name") or record["tech"]
        appearance = record.get("appearance") or {}
        try:
            vertices, triangles, bounds = _mesh_header(record["mesh"])
            uv = appearance.get("uv") or []
            if len(uv) != triangles * 3:
                raise ValueError(
                    "UV table does not match geometry "
                    f"({len(uv)} rows for {triangles * 3} indices)"
                )
            if appearance.get("unresolved"):
                raise ValueError("Unresolved material references")
            images = {}
            for position, material in enumerate(appearance.get("materials", [])):
                if not material.get("texture_id"):
                    continue
                if not material.get("texture_source"):
                    raise ValueError("Material texture has no source bundle")
                source = texture_resolver(
                    material["texture_id"], material.get("texture_source")
                )
                if source is None:
                    raise ValueError(
                        "Missing texture " + str(material["texture_id"])
                    )
                images[position] = Path(source)
        except ValueError as error:
            omitted.append(
                dict(
                    tech=tech,
                    name=name,
                    variant=record.get("variant"),
                    prefab=record.get("prefab"),
                    class_id=record.get("class_id"),
                    reason=str(error),
                )
            )
            continue
        # A lone variant keeps the original tech-only filename; multiple
        # variants of one tech get stable variant-qualified names.
        mesh = mesh_name(
            tech,
            record.get("variant_key") if tech_counts.get(tech, 0) > 1 else None,
        )
        shutil.copy2(record["mesh"], output / mesh)
        used.add(mesh)
        sidecar = dict(appearance)
        sidecar.pop("uv", None)
        sidecar["materials"] = [dict(m) for m in appearance.get("materials", [])]
        sidecar["schema_version"] = 1
        sidecar["mesh_sha256"] = hashlib.sha256(
            (output / mesh).read_bytes()
        ).hexdigest()
        uv_name = Path(mesh).stem + ".uv.bin"
        flat = [float(value) for row in uv for value in row]
        (textures / uv_name).write_bytes(struct.pack("<%df" % len(flat), *flat))
        sidecar["uv_file"] = uv_name
        used_textures.add(uv_name)
        for position, material in enumerate(sidecar.get("materials", [])):
            source = images.get(position)
            if source is None:
                continue
            image_name = hashlib.sha256(source.read_bytes()).hexdigest() + ".png"
            if not (textures / image_name).is_file():
                shutil.copy2(source, textures / image_name)
            material["texture"] = image_name
            used_textures.add(image_name)
        sidecar_name = Path(mesh).stem + ".json"
        (textures / sidecar_name).write_text(
            json.dumps(sidecar, separators=(",", ":")) + "\n", encoding="utf-8"
        )
        used_textures.add(sidecar_name)
        models.append(
            dict(
                tech=tech,
                name=name,
                mesh=mesh,
                bounds_xyz=bounds,
                vertices=vertices,
                triangles=triangles,
                variant=record.get("variant"),
                variant_key=record.get("variant_key"),
                prefab=record.get("prefab"),
                class_id=record.get("class_id"),
                unlocks=record.get("unlocks", []),
            )
        )
    for path in output.iterdir():
        if path.is_file() and path.name not in used:
            path.unlink()
    for path in textures.iterdir():
        if path.is_file() and path.name not in used_textures:
            path.unlink()
    omitted.sort(
        key=lambda r: (
            r["tech"],
            str(r.get("variant") or "").lower(),
            str(r.get("prefab") or "").lower(),
        )
    )
    document = dict(
        schema_version=1,
        material_version=3,
        models=models,
        omitted=omitted,
        source=(
            "Fragment prefabs from the selected game (EntTechData and placed "
            "world types), selected by planning fragment scan routes or the "
            "catalog Fragment kind. Static authored geometry, UVs and albedo "
            "textures; no animated shaders or web data."
        ),
    )
    (output / "index.json").write_text(
        json.dumps(document, indent=2) + "\n", encoding="utf-8"
    )
    return document


def _enum_ids(enum_path, planning):
    ids = {}
    if enum_path and Path(enum_path).is_file():
        ids.update(
            {
                name: int(number)
                for name, number in re.findall(
                    r"^\s*(\w+)\s*=\s*(\d+)",
                    Path(enum_path).read_text(encoding="utf-8-sig"),
                    re.M,
                )
            }
        )
    if isinstance(planning, dict):
        for name, number in (planning.get("tech_ids", {}) or {}).items():
            ids.setdefault(name, number)
    return ids


def extract(a):
    ensure_dir(a.output, parents=True, exist_ok=True)
    ensure_dir(a.work, parents=True, exist_ok=True)
    planning = _read_json(a.data / "planning.json")
    metadata = _read_json(a.data / "metadata.json") or {}
    catalog = _read_json(a.data / "catalog.json") or {}
    records, selection = fragment_techs(planning, metadata, catalog)
    if not records:
        raise ValueError(
            "No fragment techs found: planning.json has no fragment scan "
            "routes and the catalog has no Fragment kind. Import Planning "
            "or the map catalog first."
        )
    mapping = {}
    prefabs_db = a.game / "StreamingAssets/SNUnmanagedData/prefabs.db"
    if (
        a.enttech
        and Path(a.enttech).is_file()
        and a.enum
        and Path(a.enum).is_file()
        and prefabs_db.is_file()
    ):
        mapping = prefab_map(a.enttech, a.enum, database(prefabs_db))
    numeric = _enum_ids(a.enum, planning)
    addressables = json.loads(
        (a.game / "StreamingAssets/aa/catalog.json").read_text(encoding="utf-8-sig")
    )
    prepared = dependency_index(addressables)

    candidates = {
        record["tech"]: candidate_records(record["tech"], mapping, metadata)
        for record in records
    }
    dependencies = {}
    dependency_errors = {}
    for tech, options in candidates.items():
        for candidate in options:
            try:
                dependencies[candidate["prefab"]] = prefab_dependencies(
                    addressables, candidate["prefab"], prepared
                )
            except ValueError as error:
                dependency_errors[candidate["prefab"]] = str(error)
    cache = BundleCache(
        a.work / "bundles",
        bundle_dir(a.game),
        a.assetstudio,
        a.dotnet,
        a.game / "Managed",
        a.schema_probe,
    )
    cache.prepare(
        {name for names in dependencies.values() for name in names}
    )

    built = []
    omitted = []
    texture_bundles = set()
    texture_ids = set()
    for record in records:
        tech = record["tech"]

        def build_one(candidate, tech=tech, record=record):
            if candidate["prefab"] in dependency_errors:
                raise ValueError(dependency_errors[candidate["prefab"]])
            bundles = dependencies[candidate["prefab"]]
            folder = (
                a.work
                / "views"
                / re.sub(r"[^A-Za-z0-9_-]+", "-", tech)
                / re.sub(
                    r"[^A-Za-z0-9_-]+",
                    "-",
                    candidate["stem"] + "-" + (candidate["id"] or "prefab"),
                )
            )
            refs = cache.view(bundles, folder, candidate["prefab"])
            links = source_links(folder, refs)
            root = prefab_root(
                index(folder),
                tech,
                numeric.get(tech, -1),
                prefab_name=candidate["stem"],
                class_id=candidate["id"] or None,
            )
            model = a.work / "models" / mesh_name(tech, variant_key(candidate))
            ensure_dir(model.parent, parents=True, exist_ok=True)
            appearance = {}
            result = build_model(
                folder,
                folder,
                tech,
                numeric.get(tech, -1),
                model,
                links,
                appearance,
                root_override=root if root[0] is not None else None,
            )
            if not result and root[0] is not None:
                # The strict placed-model path rejects renderers without
                # materials; a plain prefab build still recovers the mesh.
                appearance = {}
                result = build_model(
                    folder,
                    folder,
                    tech,
                    numeric.get(tech, -1),
                    model,
                    links,
                    appearance,
                )
            if not result:
                return None
            if appearance.get("unresolved") or any(
                m.get("texture_id") and not m.get("texture_source")
                for m in appearance.get("materials", [])
            ):
                raise ValueError("Unresolved material references")
            return dict(
                tech=tech,
                name=record["name"],
                unlocks=record["unlocks"],
                mesh=model,
                appearance=appearance,
                bundles=bundles,
            )

        models, failures = attempt_variants(record, candidates[tech], build_one)
        omitted.extend(failures)
        for failure in failures:
            label = failure.get("variant") or record["name"]
            print(json.dumps(dict(event="fragment-model", message="No model for " + label)), flush=True)
        for model in models:
            built.append(model)
            texture_bundles.update(model["bundles"])
            texture_ids.update(m["texture_id"] for m in model["appearance"].get("materials", []) if m.get("texture_id"))
            print(json.dumps(dict(event="fragment-model", message="Prepared " + model["variant"])), flush=True)
    textures = TextureCache(
        a.work / "textures",
        bundle_dir(a.game),
        a.assetstudio,
        a.dotnet,
        a.game / "Managed",
    )
    textures.prepare(texture_bundles, texture_ids)
    document = publish_models(built, omitted, a.output, textures.find)
    (a.work / "assessment.json").write_text(
        json.dumps(
            dict(
                selection=selection,
                candidates=len(records),
                variants=sum(len(options) for options in candidates.values()),
                models=len(document["models"]),
                omitted=document["omitted"],
            ),
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    if not document["models"]:
        raise ValueError(
            "No fragment models recovered; omitted variants are recorded in "
            + str(a.work / "assessment.json")
        )
    print(
        json.dumps(
            dict(
                event="fragment-model",
                message=(
                    f"Built {len(document['models'])} fragment variant models, "
                    f"{len(document['omitted'])} omitted"
                ),
            )
        ),
        flush=True,
    )
    return document


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for key in ["game", "data", "output", "work", "assetstudio", "schema-probe"]:
        p.add_argument("--" + key, type=Path, required=True)
    p.add_argument("--enttech", type=Path)
    p.add_argument("--enum", type=Path)
    p.add_argument("--dotnet", default="dotnet")
    extract(p.parse_args())
