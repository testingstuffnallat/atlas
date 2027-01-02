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

import argparse, hashlib, json, math, re, shutil, struct, tempfile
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
from addressables_catalog import load_game
from fs_utils import ensure_dir
from game_layout import bundle_dir
from model_bundle_cache import BundleCache, TextureCache, shared_model_cache
from prefab_dump import prefab_stem


def _read_json(path):
    path = Path(path)
    if not path.is_file():
        return None
    try:
        return json.loads(path.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError):
        return None


def _as_dict(value):
    return value if isinstance(value, dict) else {}


def _as_list(value):
    return value if isinstance(value, list) else []


def _is_fragment(value):
    if value is True:
        return True
    return isinstance(value, str) and value.strip().casefold() in ("true", "1", "yes")

def fragment_techs(planning, metadata, catalog):
    """Ordered fragment tech records: planning scan routes, else catalog.

    Returns ``(records, source)`` where each record is
    ``{tech, name, unlocks}``. A planning document with no fragment scan
    routes (for example one imported before ``is_fragment`` existed) falls
    through to the catalog instead of selecting nothing. Wrong-typed
    containers/entries in stale or hand-edited datasets are treated as
    absent rather than crashing selection.
    """
    metadata = _as_dict(metadata)
    catalog = _as_dict(catalog)
    types = [e for e in _as_list(metadata.get("types")) if isinstance(e, dict)]

    def catalog_entry(entity):
        entity_id = entity.get("id")
        if not isinstance(entity_id, (str, int)) or isinstance(entity_id, bool):
            return {}
        return _as_dict(catalog.get(entity_id) or catalog.get(str(entity_id)))

    catalog_names = {}
    for entity in types:
        entry = catalog_entry(entity)
        tech = entity.get("tech")
        if isinstance(tech, str) and tech:
            name = entry.get("name") or entity.get("name")
            if isinstance(name, str) and name:
                catalog_names.setdefault(tech, name)

    records = {}
    if isinstance(planning, dict):
        names = _as_dict(planning.get("names"))
        for target, routes in _as_dict(planning.get("blueprints")).items():
            for route in _as_list(routes):
                if not isinstance(route, dict):
                    continue
                tech = route.get("tech")
                if (
                    route.get("kind") == "scan"
                    and _is_fragment(route.get("is_fragment"))
                    and isinstance(tech, str)
                    and tech
                    and tech != "None"
                ):
                    name = names.get(tech)
                    record = records.setdefault(
                        tech,
                        dict(
                            tech=tech,
                            name=name if isinstance(name, str) and name else catalog_names.get(tech) or tech,
                            unlocks=[],
                        ),
                    )
                    if isinstance(target, str) and target not in record["unlocks"]:
                        record["unlocks"].append(target)
        if records:
            return [records[tech] for tech in sorted(records)], "planning"

    for entity in types:
        entry = catalog_entry(entity)
        tech = entity.get("tech")
        if entry.get("kind") != "Fragment" or not isinstance(tech, str) or not tech or tech == "None":
            continue
        name = entry.get("name") or entity.get("name")
        records.setdefault(
            tech,
            dict(
                tech=tech,
                name=name if isinstance(name, str) and name else tech,
                unlocks=[],
            ),
        )
    return [records[tech] for tech in sorted(records)], "catalog"


def candidate_records(tech, mapping, metadata):
    """Prefab candidates for one tech, EntTechData first, then world types."""
    records = []
    seen = set()

    def add(record, source):
        if not isinstance(record, dict):
            return
        prefab = record.get("prefab")
        if not isinstance(prefab, str) or not prefab:
            return
        record_id = record.get("id")
        record_id = str(record_id) if isinstance(record_id, (str, int)) and not isinstance(record_id, bool) else ""
        key = (record_id, prefab)
        name = record.get("name")
        name = name if isinstance(name, str) and name else Path(prefab).stem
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
        stem = record.get("stem")
        records.append(
            dict(
                id=record_id,
                prefab=prefab,
                stem=stem if isinstance(stem, str) and stem else prefab_stem(prefab),
                name=name,
                source=source,
            )
        )

    for record in _as_list(_as_dict(mapping).get(tech)):
        add(record, "enttech")
    types = _as_list(_as_dict(metadata).get("types"))
    for entity in sorted(
        (e for e in types if isinstance(e, dict) and e.get("tech") == tech),
        key=lambda e: (
            e.get("prefab").lower() if isinstance(e.get("prefab"), str) else "",
            str(e.get("id", "")),
        ),
    ):
        add(entity, "world")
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
    prefab has no usable static mesh. Candidate-specific failures are
    recorded in ``omitted`` instead of failing the section. Returns
    ``(built, omitted)``.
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
        except Exception as error:  # per-variant isolation; cancellation is BaseException
            model = None
            reason = f"{type(error).__name__}: {error}"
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
    path = Path(path)
    raw = path.read_bytes()[:40]
    if len(raw) < 40 or raw[:8] != b"ATLAS3D1":
        raise ValueError("Model is not ATLAS3D1 geometry")
    vertices, indices = struct.unpack_from("<II", raw, 8)
    bounds = list(struct.unpack_from("<6f", raw, 16))
    if not vertices or not indices or indices % 3:
        raise ValueError("Model geometry is empty")
    if path.stat().st_size != 40 + vertices * 24 + indices * 4:
        raise ValueError("Model geometry payload does not match its header")
    if not all(math.isfinite(value) for value in bounds) or any(
        bounds[i] > bounds[i + 3] for i in range(3)
    ):
        raise ValueError("Model geometry bounds are invalid")
    return vertices, indices // 3, bounds

def publish_models(built, omitted, output, texture_resolver, provenance=None, require_models=False):
    """Write meshes, texture sidecars/images and index.json into ``output``.

    ``built`` records carry tech/name/mesh (a path)/appearance; a record
    whose textures cannot all be resolved, or whose UV table does not match
    its geometry, moves to ``omitted`` instead of publishing a broken model.
    Files are staged beside the output and swapped in; a non-empty
    output that is not already a fragment dataset (no fragment
    index.json) is refused rather than pruned.
    """
    output = Path(output)
    if output.is_symlink():
        raise ValueError("Fragment model output must not be a symbolic link")
    if output.is_dir() and any(output.iterdir()):
        marker = _read_json(output / "index.json")
        if not (
            isinstance(marker, dict)
            and marker.get("schema_version") == 1
            and isinstance(marker.get("models"), list)
            and isinstance(marker.get("omitted"), list)
        ):
            raise ValueError(
                "Refusing to replace a non-empty directory that is not "
                "a fragment model dataset: " + str(output)
            )
    omitted = list(omitted)
    # Validate every record before writing anything, so filename
    # counts reflect surviving variants and a bad record cannot
    # leave a half-published dataset.
    publishable = []
    from model_materials import AlphaSampler, guard_alpha_classification

    sampler = AlphaSampler()
    for record in sorted(
        built,
        key=lambda r: (
            str(r.get("tech") or ""),
            str(r.get("variant") or "").lower(),
            str(r.get("prefab") or "").lower(),
            str(r.get("class_id") or ""),
        ),
    ):
        tech = record.get("tech")
        name = record.get("name") or tech
        appearance = _as_dict(record.get("appearance"))
        try:
            if not isinstance(tech, str) or not tech:
                raise ValueError("Model record has no tech")
            vertices, triangles, bounds = _mesh_header(record["mesh"])
            uv = appearance.get("uv")
            if not isinstance(uv, list) or len(uv) != triangles * 3:
                raise ValueError(
                    "UV table does not match geometry "
                    f"({len(uv) if isinstance(uv, list) else 'invalid'} rows "
                    f"for {triangles * 3} indices)"
                )
            flat_uv = []
            for row in uv:
                if (
                    not isinstance(row, (list, tuple))
                    or len(row) != 2
                    or any(
                        isinstance(value, bool)
                        or not isinstance(value, (int, float))
                        or not math.isfinite(value)
                        for value in row
                    )
                ):
                    raise ValueError("UV table rows must be finite pairs")
                flat_uv.extend(float(value) for value in row)
            if appearance.get("unresolved"):
                raise ValueError("Unresolved material references")
            materials = appearance.get("materials", [])
            if not isinstance(materials, list) or any(
                not isinstance(material, dict) for material in materials
            ):
                raise ValueError("Material table is invalid")
            images = {}
            for position, material in enumerate(materials):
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
            # Never emit a classification that discards every
            # sampled fragment of a batch. Cloned materials keep
            # their texture_id/source, resolved again at write time.
            by_identity = {
                id(material): images[position]
                for position, material in enumerate(materials)
                if position in images
            }
            guard_alpha_classification(
                appearance, lambda material: by_identity.get(id(material)), sampler
            )
        except Exception as error:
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
        publishable.append(
            (record, tech, name, appearance, vertices, triangles, bounds, flat_uv, images)
        )

    tech_counts = {}
    for _record, tech, *_rest in publishable:
        tech_counts[tech] = tech_counts.get(tech, 0) + 1

    ensure_dir(output.parent, parents=True, exist_ok=True)
    stage = Path(
        tempfile.mkdtemp(prefix=output.name + ".stage-", dir=str(output.parent))
    )
    try:
        textures = stage / "textures"
        ensure_dir(textures, parents=True, exist_ok=True)
        models = []
        used_meshes = set()
        for record, tech, name, appearance, vertices, triangles, bounds, flat_uv, images in publishable:
            # A lone variant keeps the original tech-only filename;
            # multiple variants get stable variant-qualified names.
            # Sanitization collisions get a digest suffix instead of
            # two index entries pointing at one mesh.
            mesh = mesh_name(
                tech,
                record.get("variant_key") if tech_counts.get(tech, 0) > 1 else None,
            )
            if mesh in used_meshes:
                digest = hashlib.sha256(
                    "\0".join(
                        str(record.get(key) or "")
                        for key in ("tech", "variant_key", "prefab", "class_id")
                    ).encode()
                ).hexdigest()[:8]
                mesh = Path(mesh).stem + "-" + digest + ".bin"
                counter = 2
                while mesh in used_meshes:
                    mesh = Path(mesh).stem + f"-{counter}.bin"
                    counter += 1
            used_meshes.add(mesh)
            shutil.copy2(record["mesh"], stage / mesh)
            sidecar = dict(appearance)
            sidecar.pop("uv", None)
            sidecar["materials"] = [dict(m) for m in appearance.get("materials", [])]
            sidecar["schema_version"] = 1
            sidecar["mesh_sha256"] = hashlib.sha256(
                (stage / mesh).read_bytes()
            ).hexdigest()
            uv_name = Path(mesh).stem + ".uv.bin"
            (textures / uv_name).write_bytes(
                struct.pack("<%df" % len(flat_uv), *flat_uv)
            )
            sidecar["uv_file"] = uv_name
            for position, material in enumerate(sidecar.get("materials", [])):
                source = images.get(position)
                if source is None and material.get("texture_id"):
                    # Alpha-guard clones are appended after the
                    # validated positions; resolve their texture
                    # from the retained source-qualified ID.
                    resolved = texture_resolver(
                        material["texture_id"], material.get("texture_source")
                    )
                    source = Path(resolved) if resolved is not None else None
                if source is None:
                    continue
                image_name = hashlib.sha256(source.read_bytes()).hexdigest() + ".png"
                if not (textures / image_name).is_file():
                    shutil.copy2(source, textures / image_name)
                material["texture"] = image_name
            sidecar_name = Path(mesh).stem + ".json"
            (textures / sidecar_name).write_text(
                json.dumps(sidecar, separators=(",", ":")) + "\n", encoding="utf-8"
            )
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
        if require_models and not models:
            raise ValueError(
                "No fragment models recovered; previous dataset retained"
            )
        omitted.sort(
            key=lambda r: (
                str(r.get("tech") or ""),
                str(r.get("variant") or "").lower(),
                str(r.get("prefab") or "").lower(),
            )
        )
        document = dict(
            schema_version=1,
            material_version=5,
            models=models,
            omitted=omitted,
            provenance=provenance or {},
            source=(
                "Fragment prefabs from the selected game (EntTechData and placed "
                "world types), selected by planning fragment scan routes or the "
                "catalog Fragment kind. Static authored geometry, UVs and albedo "
                "textures; no animated shaders or web data."
            ),
        )
        (stage / "index.json").write_text(
            json.dumps(document, indent=2) + "\n", encoding="utf-8"
        )
        # Swap staged dataset in; the old dataset is only removed
        # once the new one is complete on disk.
        backup = None
        if output.exists():
            backup = Path(
                tempfile.mkdtemp(prefix=output.name + ".old-", dir=str(output.parent))
            )
            backup.rmdir()
            output.replace(backup)
        try:
            stage.replace(output)
        except BaseException:
            if backup is not None and backup.exists() and not output.exists():
                backup.replace(output)
            raise
        if backup is not None:
            shutil.rmtree(backup, ignore_errors=True)
        return document
    finally:
        if stage.exists():
            shutil.rmtree(stage, ignore_errors=True)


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
        for name, number in _as_dict(planning.get("tech_ids")).items():
            if isinstance(number, int) and not isinstance(number, bool):
                ids.setdefault(name, number)
    return ids


def _fingerprint(path):
    path = Path(path) if path else None
    if path is None or not path.is_file():
        return None
    return hashlib.sha256(path.read_bytes()).hexdigest()


def extract(a):
    ensure_dir(a.work, parents=True, exist_ok=True)
    planning = _read_json(a.data / "planning.json")
    metadata = _read_json(a.data / "metadata.json") or {}
    catalog = _read_json(a.data / "catalog.json") or {}
    warnings = []
    for name, value in (
        ("planning.json", planning),
        ("metadata.json", metadata),
        ("catalog.json", catalog),
    ):
        if (a.data / name).is_file() and value in (None, {}):
            warnings.append(name + " was missing, empty or malformed")
    records, selection = fragment_techs(planning, metadata, catalog)
    if not records:
        raise ValueError(
            "No fragment techs found: planning.json has no fragment scan "
            "routes and the catalog has no Fragment kind. Import Planning "
            "or the map catalog first."
        )
    mapping = {}
    prefabs_db = a.game / "StreamingAssets/SNUnmanagedData/prefabs.db"
    missing_inputs = [
        label
        for label, path in (
            ("EntTechData", a.enttech),
            ("TechType enum", a.enum),
            ("prefabs.db", prefabs_db),
        )
        if not path or not Path(path).is_file()
    ]
    if missing_inputs:
        warnings.append(
            "Fragment candidate inputs unavailable ("
            + ", ".join(missing_inputs)
            + "); using placed world types only"
        )
    else:
        try:
            mapping = prefab_map(a.enttech, a.enum, database(prefabs_db))
        except Exception as error:
            warnings.append(
                f"EntTechData candidate mapping failed ({type(error).__name__}: {error}); "
                "using placed world types only"
            )
    numeric = _enum_ids(a.enum, planning)
    if not numeric:
        warnings.append(
            "TechType enum unavailable; numeric TechTag matching is disabled"
        )
    try:
        addressables = load_game(a.game)
        prepared = dependency_index(addressables)
        dependency_setup_error = None
    except Exception as error:
        addressables = {}
        prepared = None
        dependency_setup_error = (
            f"Addressables catalog unavailable ({type(error).__name__}: {error})"
        )
        warnings.append(dependency_setup_error)

    candidates = {
        record["tech"]: candidate_records(record["tech"], mapping, metadata)
        for record in records
    }
    dependencies = {}
    dependency_errors = {}
    for tech, options in candidates.items():
        for candidate in options:
            if dependency_setup_error:
                dependency_errors[candidate["prefab"]] = dependency_setup_error
                continue
            try:
                dependencies[candidate["prefab"]] = prefab_dependencies(
                    addressables, candidate["prefab"], prepared
                )
            except Exception as error:
                dependency_errors[candidate["prefab"]] = (
                    f"{type(error).__name__}: {error}"
                )
    shared = shared_model_cache(getattr(a, "model_cache", None))
    cache = BundleCache(
        shared / "bundles" if shared else a.work / "bundles",
        bundle_dir(a.game),
        a.assetstudio,
        a.dotnet,
        a.game / "Managed",
        a.schema_probe,
        canonical=shared is not None,
    )
    prepare_error = None
    try:
        cache.prepare(
            {name for names in dependencies.values() for name in names}
        )
    except Exception as error:
        prepare_error = f"Bundle preparation failed ({type(error).__name__}: {error})"
        warnings.append(prepare_error)

    built = []
    omitted = []
    texture_bundles = set()
    texture_ids = set()
    for record in records:
        tech = record["tech"]

        def build_one(candidate, tech=tech, record=record):
            if prepare_error:
                raise ValueError(prepare_error)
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
                    candidate["stem"]
                    + "-"
                    + (candidate["id"] or "prefab")
                    + "-"
                    + variant_key(candidate),
                )
            )
            refs = cache.view(bundles, folder, candidate["prefab"])
            links = source_links(folder, refs)
            root = prefab_root(
                index(folder),
                tech,
                numeric.get(tech),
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
                numeric.get(tech),
                model,
                links,
                appearance,
                root_override=root if root[0] is not None else None,
            )
            if not result and root[0] is not None:
                # The strict placed-model path rejects renderers without
                # materials; a plain prefab build still recovers the mesh,
                # but only when its own root resolution lands on the
                # same candidate root, never a different GameObject.
                plain_root = prefab_root(index(folder), tech, numeric.get(tech))
                if plain_root != root:
                    return None
                appearance = {}
                result = build_model(
                    folder,
                    folder,
                    tech,
                    numeric.get(tech),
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
        shared / "textures" if shared else a.work / "textures",
        bundle_dir(a.game),
        a.assetstudio,
        a.dotnet,
        a.game / "Managed",
        canonical=shared is not None,
    )
    try:
        textures.prepare(texture_bundles, texture_ids)
        texture_resolver = textures.find
    except Exception as error:
        warnings.append(
            f"Texture preparation failed ({type(error).__name__}: {error})"
        )
        texture_resolver = lambda _ident, _source: None
    provenance = dict(
        selection=selection,
        warnings=warnings,
        inputs={
            name: _fingerprint(a.data / name)
            for name in ("planning.json", "metadata.json", "catalog.json")
        },
        enttech_sha256=_fingerprint(a.enttech),
        enum_sha256=_fingerprint(a.enum),
        techs=len(records),
        candidates=sum(len(options) for options in candidates.values()),
    )
    for warning in warnings:
        print(
            json.dumps(dict(event="fragment-model", message="Warning: " + warning)),
            flush=True,
        )
    if not built and dependency_setup_error:
        # Fragment models are an Unfinished option. A genuinely
        # unreadable Addressables catalog must not fail the whole
        # import, but it also must not leave a previous dataset
        # looking available: publish the explicit empty index below
        # with every omitted variant and the catalog warning.
        pass
    try:
        document = publish_models(
            built,
            omitted,
            a.output,
            texture_resolver,
            provenance=provenance,
            require_models=dependency_setup_error is None,
        )
    except ValueError:
        (a.work / "assessment.json").write_text(
            json.dumps(
                dict(
                    selection=selection,
                    warnings=warnings,
                    techs=len(records),
                    candidates=sum(len(o) for o in candidates.values()),
                    variants=sum(len(o) for o in candidates.values()),
                    models=0,
                    omitted=omitted,
                ),
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )
        raise
    (a.work / "assessment.json").write_text(
        json.dumps(
            dict(
                selection=selection,
                warnings=warnings,
                techs=len(records),
                candidates=sum(len(options) for options in candidates.values()),
                variants=sum(len(options) for options in candidates.values()),
                models=len(document["models"]),
                omitted=document["omitted"],
            ),
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    if not document["models"] and dependency_setup_error is None:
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
    p.add_argument("--model-cache", type=Path)
    extract(p.parse_args())
