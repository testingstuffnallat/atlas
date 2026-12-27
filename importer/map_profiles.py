"""Independent map variants. Only validated, complete stages replace an active profile."""

from __future__ import annotations
import hashlib, json, os, shutil, time, uuid
from pathlib import Path
import data_sections as sections
import map_artifacts
from game_profile import profile_for_id

OPTIONS = json.loads(
    (
        Path(__file__).resolve().parents[1] / "distribution/map-import-options.json"
    ).read_text(encoding="utf-8-sig")
)
BY_ID = {option["id"]: option for option in OPTIONS}
SEED = ("metadata.json", "biomes.bin", "slots.bin", "cave-batches.json")
# Terrain file ownership is the same for every game in the catalog.
MAP_FILES = ("metadata.json", "biomes.bin", *sections.files("terrain", "subnautica"))


def selected(identity, game):
    profile = game if hasattr(game, "scanner_terrain") else profile_for_id(game)
    if identity == "all":
        # Games without scanner terrain have no Mini2 imports; the
        # global actions must not fail on catalogue entries the panel
        # never offered.
        return [
            option
            for option in OPTIONS
            if profile.scanner_terrain or option["source"] == "full"
        ]
    if identity not in BY_ID:
        raise ValueError("Unknown map profile: " + identity)
    return [BY_ID[identity]]


def _has_content(path):
    path = Path(path)
    if path.is_file():
        return path.stat().st_size > 0
    return path.is_dir() and any(
        item.is_file() and item.stat().st_size > 0 for item in path.rglob("*")
    )


def mesh_ready(folder):
    """Profile mesh evidence on disk, not just profile.json's claim."""
    folder = Path(folder)
    return _has_content(folder / "mesh3d/index.json") and _has_content(
        folder / "mesh3d/terrain.bin"
    )


def textures_ready(folder):
    return _has_content(Path(folder) / "terrain-colours/index.json")


def status(root):
    """Legacy profile status, derived from artifacts where migrated.

    Migration runs first so legacy data is represented as artifacts;
    readiness then comes from actual artifact files, with the legacy
    folder as fallback evidence.
    """
    root = Path(root)
    map_artifacts.migrate(root)
    legacy = dict(
        id="legacy",
        source="legacy",
        label="Existing map",
        mesh_ready=(root / "mesh3d/index.json").is_file(),
        textures_ready=(root / "terrain-colours/index.json").is_file(),
        bytes=0,
    )
    result = [legacy]
    for option in OPTIONS:
        item = dict(
            option,
            mesh_ready=False,
            textures_ready=False,
            bytes=0,
            mesh_bytes=0,
            textures_bytes=0,
            mesh_depth_ready=False,
            mesh_depth_bytes=0,
            mesh_depth_resolution=0,
        )
        try:
            saved = json.loads(
                (root / "map-imports" / option["id"] / "profile.json").read_text(
                    encoding="utf-8-sig"
                )
            )
            if saved.get("id") == option["id"]:
                item.update({k: v for k, v in saved.items() if k not in option})
        except (OSError, ValueError, TypeError):
            pass
        # profile.json is a claim, not evidence: a deleted or
        # truncated mesh/texture tree must not read as ready (and
        # must not let a later import skip rebuilding it).
        folder = root / "map-imports" / option["id"]
        item["label"] = map_artifacts.label(option)
        artifact_mesh = map_artifacts.ready(root, "mesh", option["id"]) and (
            option["id"] not in map_artifacts.GRID_IDS
            or map_artifacts.ready(root, "grids", option["id"])
        )
        artifact_textures = map_artifacts.ready(
            root, "palette"
        ) and map_artifacts.ready(root, "mapping", option["id"])
        item["mesh_ready"] = artifact_mesh or (
            bool(item.get("mesh_ready")) and mesh_ready(folder)
        )
        item["textures_ready"] = artifact_textures or (
            bool(item.get("textures_ready")) and textures_ready(folder)
        )
        grid_id = map_artifacts.grid_id_for(option["id"])
        item["mesh_depth_ready"] = map_artifacts.ready(
            root, "mesh-depth", option["id"], grid_id
        ) or (
            bool(item.get("mesh_depth_ready"))
            and _has_content(folder / "mesh-depth/manifest.json")
        )
        for kind, field in (
            ("mesh", "mesh_bytes"), ("mapping", "textures_bytes"),
        ):
            doc = map_artifacts._read_json(
                map_artifacts.artifact_path(root, kind, option["id"])
                / "artifact.json",
                {},
            ) or {}
            if doc.get("bytes"):
                item[field] = doc["bytes"]
        grids_doc = map_artifacts._read_json(
            map_artifacts.artifact_path(root, "grids", grid_id)
            / "artifact.json",
            {},
        ) or {}
        if grids_doc.get("bytes"):
            item["mesh_bytes"] = item.get("mesh_bytes", 0) + grids_doc["bytes"]
        if item["mesh_bytes"] or item["textures_bytes"]:
            item["bytes"] = (
                item["mesh_bytes"] + item["textures_bytes"]
                + item.get("mesh_depth_bytes", 0)
            )
        result.append(item)
    return result


def safe_tree(root):
    if root.is_symlink() or (
        root.exists() and any(p.is_symlink() for p in root.rglob("*"))
    ):
        raise ValueError("Map profile contains a symbolic link")


def activate(stage, target):
    sections.ensure_dir(target.parent, parents=True, exist_ok=True)
    backup = target.parent / ("." + target.name + ".previous-" + uuid.uuid4().hex)
    if target.exists():
        target.replace(backup)
    try:
        stage.replace(target)
    except BaseException:
        if backup.exists():
            backup.replace(target)
        raise
    if backup.exists():
        shutil.rmtree(backup)


def describe(folder, option, fingerprint=None):
    mesh_bytes = texture_bytes = mesh_depth_bytes = total = 0
    for p in folder.rglob("*"):
        if not p.is_file() or p.name == "profile.json":
            continue
        size = p.stat().st_size
        total += size
        parts = p.relative_to(folder).parts
        if "terrain-colours" in parts:
            texture_bytes += size
        elif "mesh-depth" in parts:
            mesh_depth_bytes += size
        else:
            mesh_bytes += size
    mesh_depth_resolution = 0
    try:
        manifest = json.loads(
            (folder / "mesh-depth/manifest.json").read_text(encoding="utf-8-sig")
        )
        if isinstance(manifest.get("resolution"), int):
            mesh_depth_resolution = manifest["resolution"]
    except (OSError, ValueError, TypeError, AttributeError):
        pass
    doc = dict(
        option,
        version=1,
        mesh_ready=(folder / "mesh3d/index.json").is_file(),
        textures_ready=(folder / "terrain-colours/index.json").is_file(),
        bytes=total,
        mesh_bytes=mesh_bytes,
        textures_bytes=texture_bytes,
        mesh_depth_ready=mesh_depth_resolution > 0,
        mesh_depth_bytes=mesh_depth_bytes,
        mesh_depth_resolution=mesh_depth_resolution,
        updated_at=time.time(),
        source_fingerprint=fingerprint,
    )
    (folder / "profile.json").write_text(
        json.dumps(doc, indent=2) + "\n", encoding="utf-8"
    )
    return doc


def delete(root, identity, part="all"):
    # Deletion is not filtered by game: "all" must also remove
    # profiles the current game could not have imported.
    options = OPTIONS if identity == "all" else selected(identity, "subnautica")
    # Modular artifacts for the same selection go too, suppressed so
    # migration cannot resurrect them from the legacy folders.
    map_artifacts.delete_artifacts(
        root,
        map_artifacts.legacy_profile_spec(identity, part, "delete"),
    )
    for option in options:
        target = Path(root) / "map-imports" / option["id"]
        if not target.exists():
            continue
        safe_tree(target)
        if part in ("all", "mesh"):
            # Geometry deletion also removes bindings that depend on that exact mesh.
            shutil.rmtree(target)
            continue
        stage = target.parent / ("." + target.name + ".ready-" + uuid.uuid4().hex)
        try:
            shutil.copytree(target, stage)
            shutil.rmtree(stage / "terrain-colours", ignore_errors=True)
            previous = json.loads(
                (stage / "profile.json").read_text(encoding="utf-8-sig")
            )
            describe(stage, option, previous.get("source_fingerprint"))
            activate(stage, target)
        finally:
            if stage.exists():
                shutil.rmtree(stage)


def deduplicate_textures(folder, pool):
    """Immutable content-addressed PNG hardlinks, with cross-volume copy fallback."""
    sections.ensure_dir(pool, parents=True, exist_ok=True)
    for image in folder.rglob("*.png"):
        key = hashlib.sha256(image.read_bytes()).hexdigest() + ".png"
        shared = pool / key
        if not shared.exists():
            temporary = pool / (key + "." + uuid.uuid4().hex)
            shutil.copy2(image, temporary)
            temporary.replace(shared)
        image.unlink()
        try:
            os.link(shared, image)
        except OSError:
            shutil.copy2(shared, image)


def execute(importer, identity, part="all", action="import"):
    options = selected(identity, importer.profile)
    if not importer.__dict__.get("_size_context"):
        importer._size_context = {
            "mode": "map-profile",
            "selected_options": [],
            "selected_maps": [option["id"] for option in options],
            "selected_textures": [
                option["id"] for option in options if part in ("textures", "all")
            ],
        }
    if (
        importer.__dict__.get("_suppress_profile_timing")
        or len(options) != 1
        or not hasattr(importer, "_timing")
    ):
        return _execute(importer, identity, part, action)
    with importer._timing().measure("stage", "profile-" + options[0]["id"]):
        return _execute(importer, identity, part, action)


def _execute(importer, identity, part="all", action="import"):
    from import_game import validate_view_mesh, validate_terrain_colours, emit

    options = selected(identity, importer.profile)
    if not importer.profile.scanner_terrain and any(
        option["source"] != "full" for option in options
    ):
        raise ValueError(
            f"Mini2 map imports are not available for {importer.profile.label}; "
            "choose a Full Terrain map import."
        )
    core = importer.output

    def result_line(option, part_name, succeeded, detail=""):
        # Per-option evidence for failure state: the runner clears a
        # Failed Import only for options named here, never for the
        # whole job merely because it exited successfully.
        key = f"map:{option['id']}:{part_name}"
        emit(
            event="import-option-result",
            stage="profile-" + option["id"],
            option=key,
            status="succeeded" if succeeded else "failed",
            message=f"Imported {key}" if succeeded else f"Failed Import: {key}",
            detail=str(detail)[:4096],
        )

    fingerprint = hashlib.sha256(
        (importer.scratch / "source-fingerprint.json").read_bytes()
    ).hexdigest()
    for option in options:
        importer.check_cancel()
        importer.args.terrain_source = option["source"]
        importer.args.terrain_resolution = option["raster_resolution"]
        importer.args.mesh_detail = option["cell_metres"]
        importer.args.tiled_mesh = True
        target = core / "map-imports" / option["id"]
        safe_tree(target)
        previous = {}
        if (target / "profile.json").is_file():
            previous = json.loads(
                (target / "profile.json").read_text(encoding="utf-8-sig")
            )
        if previous.get("source_fingerprint") not in (None, fingerprint):
            raise ValueError(
                "This profile belongs to another game installation; delete it before importing from this installation."
            )
        previous_mesh_ready = bool(previous.get("mesh_ready")) and mesh_ready(target)
        previous_textures_ready = bool(
            previous.get("textures_ready")
        ) and textures_ready(target)
        want_mesh = part in ("all", "mesh") and (
            action == "reimport" or not previous_mesh_ready
        )
        want_textures = part in ("all", "textures") and (
            action == "reimport" or not previous_textures_ready or want_mesh
        )
        if not want_mesh and not want_textures:
            # Already imported and not reimporting: the saved
            # profile record is the evidence for both parts.
            if part in ("all", "mesh") and previous_mesh_ready:
                result_line(option, "mesh", True)
            if part in ("all", "textures") and previous_textures_ready:
                result_line(option, "textures", True)
            continue
        if want_textures and not want_mesh and not previous_mesh_ready:
            if identity == "all":
                continue
            raise ValueError("Import this profile mesh before its textures")
        stage = importer.scratch / ("map-profile.ready-" + uuid.uuid4().hex)
        data = importer.build / "data"
        try:
            if data.exists():
                shutil.rmtree(data)
            sections.ensure_dir(data)
            if target.exists():
                shutil.copytree(target, data, dirs_exist_ok=True)
            if want_mesh:
                for name in SEED:
                    if not (core / name).is_file():
                        raise ValueError(
                            "Import core map data before adding map profiles: missing "
                            + name
                        )
                    sections.copy_file(core / name, data / name)
                shutil.rmtree(data / "mesh3d", ignore_errors=True)
                shutil.rmtree(data / "terrain-colours", ignore_errors=True)
                # A rebuilt mesh invalidates the sidecar; the
                # runner regenerates it when Mesh Depth is opted in.
                shutil.rmtree(data / "mesh-depth", ignore_errors=True)
                importer.args.terrain_source = option["source"]
                importer.args.terrain_resolution = option["raster_resolution"]
                importer.args.mesh_detail = option["cell_metres"]
                importer.args.tiled_mesh = True
                if want_textures:
                    # Palette extraction reads only game inputs, so it
                    # overlaps terrain; sampling still waits for the mesh.
                    importer.parallel_stages(
                        [
                            ("profile-terrain", importer.rasterize),
                            (
                                "profile-materials",
                                importer.terrain_colour_materials,
                            ),
                        ]
                    )
                else:
                    importer.rasterize()
                validate_view_mesh(data / "mesh3d")
            if want_textures:
                importer.terrain_colours(data, materials_ready=want_mesh)
                importer.finalising("Validating terrain textures", 0.1)
                validate_terrain_colours(data)
                importer.finalising("Deduplicating terrain textures", 0.25)
                deduplicate_textures(
                    data / "terrain-colours", importer.scratch / "texture-pool"
                )
            importer.finalising("Preparing saved map files", 0.45)
            sections.ensure_dir(stage)
            for name in (*MAP_FILES, "mesh3d", "terrain-colours", "mesh-depth"):
                source = data / name
                if source.is_dir():
                    shutil.copytree(source, stage / name, copy_function=os.link)
                elif source.is_file():
                    shutil.copy2(source, stage / name)
            # A profile activates only with the parts it claims:
            # missing terrain rasters or texture index would
            # otherwise publish as a ready profile with holes.
            required = []
            if want_mesh or previous_mesh_ready:
                required += [*MAP_FILES, "mesh3d/index.json", "mesh3d/terrain.bin"]
            if want_textures:
                required.append("terrain-colours/index.json")
            missing = [
                name for name in required if not _has_content(stage / name)
            ]
            if missing:
                raise ValueError(
                    "Map profile "
                    + option["id"]
                    + " did not generate "
                    + ", ".join(missing)
                )
            importer.finalising("Writing map profile index", 0.75)
            describe(stage, option, fingerprint)
            importer.finalising("Activating saved map", 0.85)
            importer.check_cancel()
            activate(stage, target)
            importer.finalising("Saved map is ready", 0.98)
            emit(event="progress", stage="Saved map profile", profile=option["id"])
            if want_mesh:
                result_line(option, "mesh", True)
            elif part in ("all", "mesh") and previous_mesh_ready:
                result_line(option, "mesh", True)
            if want_textures:
                result_line(option, "textures", True)
            elif part in ("all", "textures") and previous_textures_ready:
                result_line(option, "textures", True)
        except BaseException as error:
            if type(error).__name__ != "ImportCancelled" and not getattr(importer, "user_cancelled", lambda: False)():
                # The stage is discarded and the previous profile
                # stays live. A textures-only failure keeps the
                # proven mesh; a mesh failure proves neither new
                # part, so both wanted parts stay failed.
                if want_mesh:
                    result_line(option, "mesh", False, error)
                elif previous_mesh_ready:
                    result_line(option, "mesh", True)
                if want_textures:
                    result_line(option, "textures", False, error)
            raise
        finally:
            if stage.exists():
                shutil.rmtree(stage)
    emit(event="complete", stage="Map profiles ready", profiles=status(core))


def compress_tiles(folder):
    import zlib

    index_path = folder / "index.json"
    doc = json.loads(index_path.read_text(encoding="utf-8-sig"))
    for tile in doc.get("tiles", []):
        name = tile.get("file")
        if not name or tile.get("compression") == "zlib":
            continue
        source = folder / name
        if source.suffix != ".bin" or not source.is_file():
            continue
        destination = source.with_suffix(".bin.z")
        destination.write_bytes(zlib.compress(source.read_bytes(), 1))
        source.unlink()
        tile["file"] = destination.relative_to(folder).as_posix()
        tile["compression"] = "zlib"
    index_path.write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
