"""Modular map artifacts: grids, terrain mesh, texture palette, mapping.

Storage (inside the dataset root)::

    map-artifacts/
      grids/<id>/            metadata.json, biomes.bin, depth-*.bin, cave files
      meshes/<id>/           mesh3d/
      palette/               index.json (materials only) + PNGs
      mappings/<id>/         index.json, vertex-types.bin,
                             material-sampling*.json, tiles/
      mesh-depth/<mesh>--<grid>/   manifest.json + strips (Rust generated)
      views/                 Rust owned; Python never writes here
      migration.json

Every artifact folder carries ``artifact.json`` describing its kind, id,
source/detail, measured bytes, per-file sizes and hashes, and the
fingerprints that bind it to its inputs. Readiness is always derived
from the files on disk (existence, sizes, manifest identity), never
from ``artifact.json`` claims alone.

Legacy profile/core data (``map-imports/<id>/`` and the core terrain
files) is migrated into artifacts by hardlink/copy before status,
import or delete work, is retained untouched as a fallback, and a
deleted migrated artifact is recorded as suppressed in
``migration.json`` so it does not resurrect from the legacy folders.
"""

from __future__ import annotations

import concurrent.futures
import contextlib
import hashlib
import json
import os
import shutil
import struct
import time
import uuid
from pathlib import Path

import data_sections as sections

OPTIONS = json.loads(
    (
        Path(__file__).resolve().parents[1] / "distribution/map-import-options.json"
    ).read_text(encoding="utf-8-sig")
)
BY_ID = {option["id"]: option for option in OPTIONS}

# Grid artifacts exist only for the 4 m / 2 m / 1 m catalogue entries;
# finer detail refines the mesh only and reuses the 1 m raster.
GRID_IDS = tuple(
    option["id"] for option in OPTIONS if option["cell_metres"] >= 1
)
MESH_IDS = tuple(option["id"] for option in OPTIONS)

DEPTH_FILES = (
    "depth-islands.bin",
    "depth-surface.bin",
    "depth-jellyshroom.bin",
    "depth-lost-river.bin",
    "depth-ilz.bin",
    "depth-lava-lakes.bin",
)
CAVE_FILES = (
    "cave-interval-offsets.bin",
    "cave-intervals.bin",
    "small-cave-groups.bin",
    "small-cave-surface-groups.bin",
    "small-cave-surface-ceilings.bin",
)
GRID_FILES = ("metadata.json", "biomes.bin", *DEPTH_FILES, *CAVE_FILES)
# World seed a grid/mesh generation reads. Grids need the whole seed;
# a mesh needs metadata/cave seed only, never a grid artifact.
SEED_FILES = ("metadata.json", "biomes.bin", "slots.bin", "cave-batches.json")
MESH_SEED_FILES = ("metadata.json", "slots.bin", "cave-batches.json")

KINDS = ("grids", "mesh", "palette", "mapping", "mesh-depth")
_KIND_FOLDER = {
    "grids": "grids",
    "mesh": "meshes",
    "palette": "palette",
    "mapping": "mappings",
    "mesh-depth": "mesh-depth",
}


def label(option):
    """User-facing source label; Full Terrain replaces Full Mesh."""
    source = "Full Terrain" if option["source"] == "full" else "Mini2 Scanner"
    detail = option["detail_numerator"] / option["detail_denominator"]
    text = f"{detail:g} m" if detail >= 1 else (
        f"1/{option['detail_denominator']} m"
    )
    return f"{source} – {text}"


def grid_id_for(mesh_id):
    """Grid artifact a mesh pairs with (finer meshes reuse the 1 m grid)."""
    option = BY_ID[mesh_id]
    if mesh_id in GRID_IDS:
        return mesh_id
    for candidate in OPTIONS:
        if (
            candidate["source"] == option["source"]
            and candidate["cell_metres"] == 1
        ):
            return candidate["id"]
    raise ValueError("No grid artifact for " + mesh_id)


def artifacts_root(root):
    return Path(root) / "map-artifacts"


def artifact_path(root, kind, identity=None, grid_id=None):
    base = artifacts_root(root)
    if kind == "palette":
        return base / "palette"
    if kind == "mesh-depth":
        return base / "mesh-depth" / f"{identity}--{grid_id}"
    return base / _KIND_FOLDER[kind] / identity


def result_key(kind, identity=None, grid_id=None):
    if kind == "palette":
        return "map-artifact:palette"
    if kind == "mesh-depth":
        return f"map-artifact:mesh-depth:{identity}:{grid_id}"
    segment = "grid" if kind == "grids" else kind
    return f"map-artifact:{segment}:{identity}"


def _normalise(item):
    if not isinstance(item, dict):
        raise ValueError("Map artifact entries must be objects")
    kind = item.get("kind")
    if kind == "grid":
        kind = "grids"
    if kind not in KINDS:
        raise ValueError(f"Unknown map artifact kind: {kind!r}")
    identity = item.get("id")
    if kind == "palette":
        if identity not in (None, "palette"):
            raise ValueError("The texture palette has no per-resolution id")
        identity = "palette"
    elif identity not in BY_ID:
        raise ValueError(f"Unknown map artifact id: {identity!r}")
    elif kind == "mesh-depth":
        grid_id = item.get("grid_id")
        if grid_id not in GRID_IDS:
            raise ValueError(f"Unknown Mesh Depth grid id: {grid_id!r}")
        return {"kind": kind, "id": identity, "grid_id": grid_id}
    elif kind == "grids" and identity not in GRID_IDS:
        raise ValueError(
            f"{label(BY_ID[identity])} has no separate grid artifact; "
            f"use {grid_id_for(identity)}"
        )
    return {"kind": kind, "id": identity}


def parse_spec(spec, allow_empty=False):
    """Parse and validate a --map-artifacts / --setup-artifacts JSON spec."""
    if isinstance(spec, (str, bytes)):
        try:
            spec = json.loads(spec)
        except ValueError as error:
            raise ValueError("Invalid map artifact JSON: " + str(error)) from error
    if not isinstance(spec, dict):
        raise ValueError("Map artifact spec must be a JSON object")
    action = spec.get("action", "import")
    if action not in ("import", "reimport", "delete"):
        raise ValueError(f"Unknown map artifact action: {action!r}")
    raw = spec.get("artifacts")
    if not isinstance(raw, list) or (not raw and not allow_empty):
        raise ValueError("Map artifact spec selects no artifacts")
    artifacts = []
    seen = set()
    for item in raw:
        entry = _normalise(item)
        key = (entry["kind"], entry["id"], entry.get("grid_id"))
        if key not in seen:
            seen.add(key)
            artifacts.append(entry)
    regenerate = spec.get("regenerate_dependents", True)
    if not isinstance(regenerate, bool):
        raise ValueError("regenerate_dependents must be a boolean")
    return {
        "action": action,
        "artifacts": artifacts,
        "regenerate_dependents": regenerate,
    }


def legacy_profile_spec(identity, part="all", action="import", scanner=True):
    """Translate a legacy --map-profile selection into an artifact spec."""
    if identity == "all":
        options = [
            option
            for option in OPTIONS
            if scanner or option["source"] == "full"
        ]
    elif identity in BY_ID:
        options = [BY_ID[identity]]
    else:
        raise ValueError("Unknown map profile: " + str(identity))
    artifacts = []
    for option in options:
        if part in ("all", "mesh"):
            if option["id"] in GRID_IDS:
                artifacts.append({"kind": "grids", "id": option["id"]})
            artifacts.append({"kind": "mesh", "id": option["id"]})
        if part in ("all", "textures"):
            # The palette is shared: a legacy delete removes it only
            # when every profile is being deleted.
            if action != "delete" or identity == "all":
                artifacts.append({"kind": "palette", "id": "palette"})
            artifacts.append({"kind": "mapping", "id": option["id"]})
    return {
        "action": action,
        "artifacts": artifacts,
        "regenerate_dependents": True,
    }


def legacy_setup_spec(identities, textures=None, scanner=True):
    """Translate legacy --setup-maps/--setup-textures into an artifact spec."""
    requested = [name for name in identities.split(",") if name]
    textured = (
        list(requested)
        if textures is None
        else [name for name in textures.split(",") if name]
    )
    for name in [*requested, *textured]:
        if name not in BY_ID:
            raise ValueError("Select at least one supported map import")
    # Textures alone still complete alone: their matching mesh (and
    # grid) is auto-included instead of failing the selection.
    for name in textured:
        if name not in requested:
            requested.append(name)
    if not requested:
        raise ValueError("Select at least one supported map import")
    artifacts = []
    for option in OPTIONS:
        if option["id"] not in requested:
            continue
        if option["id"] in GRID_IDS:
            artifacts.append({"kind": "grids", "id": option["id"]})
        artifacts.append({"kind": "mesh", "id": option["id"]})
        if option["id"] in textured:
            artifacts.append({"kind": "palette", "id": "palette"})
            artifacts.append({"kind": "mapping", "id": option["id"]})
    return {
        "action": "import",
        "artifacts": artifacts,
        "regenerate_dependents": True,
    }


def default_spec(source, resolution, detail, part="all", scanner=True):
    """Artifact spec for a legacy section import at the selected detail.

    ``terrain`` maps to grids only, ``mesh3d`` to mesh only and
    ``terrain-colours`` to palette+mapping (which auto-includes its
    exact mesh). The catalogue entry is chosen by source and detail,
    falling back to the entry whose raster matches the resolution.
    """
    if not scanner:
        source = "full"
    candidates = [o for o in OPTIONS if o["source"] == source]
    chosen = None
    if detail is not None:
        chosen = next(
            (o for o in candidates if abs(o["cell_metres"] - detail) < 1e-9),
            None,
        )
    if chosen is None:
        chosen = next(
            (o for o in candidates if o["raster_resolution"] == resolution),
            candidates[0],
        )
    artifacts = []
    if part in ("all", "terrain"):
        if chosen["id"] in GRID_IDS:
            artifacts.append({"kind": "grids", "id": chosen["id"]})
    if part == "all":
        artifacts.append({"kind": "mesh", "id": chosen["id"]})
    if part == "mesh3d":
        artifacts.append({"kind": "mesh", "id": chosen["id"]})
    if part in ("all", "terrain-colours"):
        artifacts.append({"kind": "palette", "id": "palette"})
        artifacts.append({"kind": "mapping", "id": chosen["id"]})
    return {
        "action": "reimport",
        "artifacts": artifacts,
        "regenerate_dependents": True,
    }


def _read_json(path, default=None):
    try:
        return json.loads(Path(path).read_text(encoding="utf-8-sig"))
    except (OSError, ValueError, TypeError):
        return default


def _has_content(path):
    path = Path(path)
    return path.is_file() and path.stat().st_size > 0


def _sha256(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def geometry_signature(path):
    """FNV-1a 64 of the overview mesh, matching TerrainProbe/Mesh Depth."""
    value = 14695981039346656037
    with Path(path).open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            for byte in block:
                value = ((value ^ byte) * 1099511628211) & 0xFFFFFFFFFFFFFFFF
    return f"{value:016x}"


def material_type_ids(materials):
    return sorted(
        {
            material["type"]
            for material in materials or []
            if isinstance(material, dict)
            and isinstance(material.get("type"), int)
        }
    )


def _canonical(value):
    """Canonical form matching Rust `canonical_json` exactly.

    Numbers: integral values as integers, other floats as
    IEEE-754 bits, because Python and Rust format float
    exponents differently (1e-07 vs 1e-7) and fresh palettes
    failed verification. Strings escape non-ASCII as UTF-16
    code units, matching the Rust side.
    """
    if value is None:
        return "null"
    if value is True:
        return "true"
    if value is False:
        return "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, float):
        if value == int(value) and abs(value) < 9.0e15:
            return str(int(value))
        return "f" + struct.pack(">d", value).hex()
    if isinstance(value, str):
        out = ['"']
        for ch in value:
            if ch == '"':
                out.append('\\"')
            elif ch == "\\":
                out.append("\\\\")
            elif ch == "\n":
                out.append("\\n")
            elif ch == "\r":
                out.append("\\r")
            elif ch == "\t":
                out.append("\\t")
            elif ord(ch) < 0x20:
                out.append(f"\\u{ord(ch):04x}")
            elif ord(ch) > 0x7E:
                encoded = ch.encode("utf-16-be")
                for index in range(0, len(encoded), 2):
                    out.append(f"\\u{int.from_bytes(encoded[index:index+2], 'big'):04x}")
            else:
                out.append(ch)
        out.append('"')
        return "".join(out)
    if isinstance(value, (list, tuple)):
        return "[" + ",".join(_canonical(item) for item in value) + "]"
    if isinstance(value, dict):
        return (
            "{"
            + ",".join(
                _canonical(str(key)) + ":" + _canonical(value[key])
                for key in sorted(value, key=str)
            )
            + "}"
        )
    return _canonical(str(value))


def palette_fingerprint(materials, folder=None):
    """Fingerprint of material records plus referenced PNG contents."""
    records = []
    for material in materials or []:
        if not isinstance(material, dict):
            continue
        record = dict(material)
        if folder is not None:
            for key in ("main", "side", "cap"):
                texture = record.get(key)
                name = texture.get("texture") if isinstance(texture, dict) else texture
                if name and (Path(folder) / name).is_file():
                    record[key + "_sha256"] = _sha256(Path(folder) / name)
        records.append(record)
    return hashlib.sha256(_canonical(records).encode()).hexdigest()


def palette_index(folder):
    """Normalised palette index: materials only, fingerprint, type ids."""
    doc = _read_json(Path(folder) / "index.json", {}) or {}
    materials = doc.get("materials") or []
    return {
        "version": 1,
        "materials": materials,
        "palette_fingerprint": palette_fingerprint(materials, folder),
        "material_type_ids": material_type_ids(materials),
    }


def _mesh_index(folder):
    return _read_json(Path(folder) / "mesh3d/index.json", {}) or {}


def mesh_ready(folder):
    folder = Path(folder)
    terrain = folder / "mesh3d/terrain.bin"
    if not _has_content(terrain) or not _has_content(folder / "mesh3d/index.json"):
        return False
    try:
        with terrain.open("rb") as stream:
            header = stream.read(16)
        if len(header) < 16 or header[:8] != b"ATLAS3D1":
            return False
        vertices, indices = struct.unpack_from("<II", header, 8)
        if terrain.stat().st_size != 40 + vertices * 24 + indices * 4:
            return False
    except OSError:
        return False
    index = _mesh_index(folder)
    if index.get("vertices") != vertices or index.get("triangles") != indices // 3:
        return False
    for tile in index.get("tiles") or []:
        try:
            target = folder / "mesh3d" / tile["file"]
            if not _has_content(target):
                return False
        except (KeyError, TypeError):
            return False
    return True


def grids_ready(folder, identity):
    folder = Path(folder)
    option = BY_ID[identity]
    resolution = option["raster_resolution"]
    if not all(_has_content(folder / name) for name in GRID_FILES):
        return False
    metadata = _read_json(folder / "metadata.json", {}) or {}
    if metadata.get("width") != resolution or metadata.get("height") != resolution:
        return False
    cells = resolution * resolution
    if (folder / "biomes.bin").stat().st_size != cells:
        return False
    for name in (*DEPTH_FILES, "small-cave-surface-ceilings.bin"):
        if (folder / name).stat().st_size != cells * 4:
            return False
    if (folder / "cave-interval-offsets.bin").stat().st_size != (cells + 1) * 4:
        return False
    intervals = (folder / "cave-intervals.bin").stat().st_size
    if intervals % 8:
        return False
    if (folder / "small-cave-groups.bin").stat().st_size != intervals // 8:
        return False
    if (folder / "small-cave-surface-groups.bin").stat().st_size != cells:
        return False
    return True


def palette_ready(folder):
    folder = Path(folder)
    doc = _read_json(folder / "index.json", {}) or {}
    materials = doc.get("materials") or []
    if not materials or not material_type_ids(materials):
        return False
    # A palette record must not claim bindings; those live in mappings.
    if doc.get("vertex_count") is not None or (folder / "vertex-types.bin").exists():
        return False
    for material in materials:
        if not isinstance(material, dict):
            return False
        for key in ("main", "side", "cap"):
            texture = material.get(key)
            name = texture.get("texture") if isinstance(texture, dict) else texture
            if name and not _has_content(folder / name):
                return False
    return any(folder.glob("*.png"))


def mapping_ready(folder, root=None, identity=None):
    folder = Path(folder)
    doc = _read_json(folder / "index.json", {}) or {}
    vertices = doc.get("vertex_count")
    if not isinstance(vertices, int) or vertices <= 0:
        return False
    types = folder / "vertex-types.bin"
    if not types.is_file() or types.stat().st_size != vertices:
        return False
    if not _has_content(folder / "material-sampling.json"):
        return False
    sampling = _read_json(folder / "material-sampling-index.json")
    if sampling is not None:
        for tile in sampling.get("tiles") or []:
            try:
                target = folder / tile["file"]
                if target.stat().st_size != tile["report"]["vertex_count"]:
                    return False
            except (KeyError, TypeError, OSError):
                return False
    if root is not None and identity is not None:
        # Bindings belong to one exact mesh and one palette type set.
        mesh = artifact_path(root, "mesh", identity) / "mesh3d/terrain.bin"
        if not mesh.is_file():
            return False
        if doc.get("source_mesh_sha256") != _sha256(mesh):
            return False
        palette = _read_json(artifact_path(root, "palette") / "index.json", {}) or {}
        if palette and doc.get("material_type_ids") not in (
            None,
            palette.get("material_type_ids"),
        ):
            return False
    return True


def mesh_depth_ready(folder, mesh_id=None, grid_id=None):
    folder = Path(folder)
    manifest = _read_json(folder / "manifest.json")
    if not isinstance(manifest, dict):
        return False
    if mesh_id is not None:
        option = BY_ID[mesh_id]
        cell = manifest.get("cell_metres")
        if not isinstance(cell, (int, float)) or abs(cell - option["cell_metres"]) > 1e-6:
            return False
    if grid_id is not None:
        resolution = BY_ID[grid_id]["raster_resolution"]
        if manifest.get("profile_width") != resolution:
            return False
        if manifest.get("profile_height") not in (None, resolution):
            return False
    strips = manifest.get("strips")
    if not isinstance(strips, list) or not strips:
        return False
    for strip in strips:
        try:
            target = folder / strip["file"]
            if not target.is_file() or target.stat().st_size != strip["bytes"]:
                return False
        except (KeyError, TypeError, OSError):
            return False
    return True


def ready(root, kind, identity=None, grid_id=None):
    folder = artifact_path(root, kind, identity, grid_id)
    if kind == "grids":
        return grids_ready(folder, identity)
    if kind == "mesh":
        return mesh_ready(folder)
    if kind == "palette":
        return palette_ready(folder)
    if kind == "mapping":
        return mapping_ready(folder, root, identity)
    if kind == "mesh-depth":
        return mesh_depth_ready(folder, identity, grid_id)
    raise ValueError("Unknown map artifact kind: " + str(kind))


def existing_mesh_depth(root):
    """[(mesh_id, grid_id)] for every mesh-depth artifact folder present."""
    base = artifacts_root(root) / "mesh-depth"
    found = []
    if base.is_dir():
        for entry in sorted(base.iterdir()):
            if not entry.is_dir() or "--" not in entry.name:
                continue
            mesh_id, grid_id = entry.name.split("--", 1)
            if mesh_id in BY_ID and grid_id in GRID_IDS:
                found.append((mesh_id, grid_id))
    return found


def describe(folder, kind, identity=None, grid_id=None, fingerprint=None,
             migrated_from=None):
    """Write artifact.json from the actual files; return the document.

    ``bytes`` and ``files`` cover every file except artifact.json
    itself. Hashing is parallel: mesh tiles are the bulk of an import
    and hashlib releases the GIL on large blocks.
    """
    folder = Path(folder)
    paths = sorted(
        p for p in folder.rglob("*")
        if p.is_file() and p.name != "artifact.json"
    )

    def entry(path):
        return {
            "path": path.relative_to(folder).as_posix(),
            "bytes": path.stat().st_size,
            "sha256": _sha256(path),
        }

    if len(paths) > 8:
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            files = list(pool.map(entry, paths))
    else:
        files = [entry(path) for path in paths]
    option = BY_ID.get(identity) if identity else None
    doc = {
        "version": 1,
        "kind": kind,
        "id": identity or "palette",
        "bytes": sum(item["bytes"] for item in files),
        "files": files,
        "source_fingerprint": fingerprint,
        "updated_at": time.time(),
    }
    if option is not None:
        doc.update(
            source=option["source"],
            label=label(option),
            detail_numerator=option["detail_numerator"],
            detail_denominator=option["detail_denominator"],
            cell_metres=option["cell_metres"],
            raster_resolution=option["raster_resolution"],
        )
    if kind == "grids":
        doc["grid_id"] = identity
    if kind == "mesh":
        terrain = folder / "mesh3d/terrain.bin"
        if terrain.is_file():
            doc["mesh_signature"] = geometry_signature(terrain)
            doc["source_mesh_sha256"] = _sha256(terrain)
        index = _mesh_index(folder)
        doc["vertex_count"] = index.get("vertices")
        doc["triangle_count"] = index.get("triangles")
    if kind == "palette":
        index = palette_index(folder)
        doc["palette_fingerprint"] = index["palette_fingerprint"]
        doc["material_type_ids"] = index["material_type_ids"]
    if kind == "mapping":
        index = _read_json(folder / "index.json", {}) or {}
        for key in (
            "vertex_count", "index_count", "geometry_signature",
            "source_mesh_sha256", "palette_fingerprint", "material_type_ids",
        ):
            if index.get(key) is not None:
                doc[key] = index[key]
        doc["mesh_signature"] = index.get("geometry_signature")
        doc["grid_id"] = grid_id_for(identity)
    if kind == "mesh-depth":
        doc["id"] = f"{identity}--{grid_id}"
        doc["mesh_id"] = identity
        doc["grid_id"] = grid_id
        manifest = _read_json(folder / "manifest.json", {}) or {}
        doc["mesh_signature"] = manifest.get("mesh_signature")
        doc["resolution"] = manifest.get("resolution")
    if migrated_from:
        doc["migrated_from"] = migrated_from
    (folder / "artifact.json").write_text(
        json.dumps(doc, indent=2) + "\n", encoding="utf-8"
    )
    return doc


def _metadata_game_id(metadata):
    return metadata.get("game_id") or "subnautica"


def _metadata_type_ids(metadata):
    return [
        entry.get("id") if isinstance(entry, dict) else None
        for entry in metadata.get("types", [])
    ]


def _write_json_atomic(path, document):
    temporary = path.with_name(path.name + ".tmp-" + uuid.uuid4().hex)
    try:
        temporary.write_text(
            json.dumps(document, indent=2) + "\n", encoding="utf-8"
        )
        os.replace(temporary, path)
    finally:
        temporary.unlink(missing_ok=True)


def sync_grid_metadata(root, core_metadata=None, lock=None):
    """Synchronise grid metadata from published core metadata.

    Full setup snapshots grid seed metadata before catalog
    augmentation appends entity types to core. Once core has
    published, each compatible grid artifact receives the complete
    core catalogue resized to its own raster dimensions, and its
    artifact manifest entry is updated. Incompatible grids are left
    untouched and reported as skipped; runtime validation remains
    responsible for rejecting genuinely different game data.
    """
    root = Path(root)
    if core_metadata is None:
        core_metadata = _read_json(root / "metadata.json", None)
    if not isinstance(core_metadata, dict):
        return {"synced": [], "skipped": list(GRID_IDS)}
    core_types = _metadata_type_ids(core_metadata)

    def run():
        synced, skipped = [], []
        for identity in GRID_IDS:
            folder = artifact_path(root, "grids", identity)
            metadata_path = folder / "metadata.json"
            if not metadata_path.is_file():
                continue
            grid_metadata = _read_json(metadata_path, None)
            if not isinstance(grid_metadata, dict):
                skipped.append(identity)
                continue
            grid_types = _metadata_type_ids(grid_metadata)
            compatible = (
                _metadata_game_id(grid_metadata)
                == _metadata_game_id(core_metadata)
                and grid_metadata.get("origin") == core_metadata.get("origin")
                and grid_metadata.get("world_size")
                == core_metadata.get("world_size")
                and grid_metadata.get("biomes") == core_metadata.get("biomes")
                and len(grid_types) <= len(core_types)
                and grid_types == core_types[:len(grid_types)]
            )
            if not compatible:
                skipped.append(identity)
                continue
            resolution = BY_ID[identity]["raster_resolution"]
            document = dict(core_metadata)
            document["width"] = resolution
            document["height"] = resolution
            if grid_metadata == document:
                synced.append(identity)
                continue
            _write_json_atomic(metadata_path, document)
            artifact_path_json = folder / "artifact.json"
            artifact = _read_json(artifact_path_json, None)
            if isinstance(artifact, dict):
                files = artifact.get("files")
                if isinstance(files, list):
                    entry = next(
                        (
                            item for item in files
                            if isinstance(item, dict)
                            and item.get("path") == "metadata.json"
                        ),
                        None,
                    )
                    if entry is None:
                        entry = {"path": "metadata.json"}
                        files.append(entry)
                    entry["bytes"] = metadata_path.stat().st_size
                    entry["sha256"] = _sha256(metadata_path)
                    artifact["bytes"] = sum(
                        item.get("bytes", 0)
                        for item in files
                        if isinstance(item, dict)
                        and isinstance(item.get("bytes"), int)
                    )
                artifact["updated_at"] = time.time()
                _write_json_atomic(artifact_path_json, artifact)
            synced.append(identity)
        return {"synced": synced, "skipped": skipped}

    if lock is None:
        return run()
    with lock:
        return run()


def plan(root, spec, scanner=True, allow_empty=False):
    """Dependency plan for a spec against the artifacts actually present.

    Returns a JSON-serialisable dict. ``generate``/``delete``/
    ``invalidate`` entries carry their result key; ``auto_included``
    names dependencies the selection pulled in; ``groups`` clusters
    grid/mesh generation by source so one source triangle generation
    feeds every selected output of that source. Nothing is removed
    silently: dependents a reimport cannot keep appear in
    ``invalidate`` (or ``generate`` when regeneration was requested).
    """
    root = Path(root)
    spec = parse_spec(spec, allow_empty=allow_empty)
    action = spec["action"]
    requested = spec["artifacts"]
    if not scanner and action != "delete":
        for entry in requested:
            if entry["id"] in BY_ID and BY_ID[entry["id"]]["source"] != "full":
                raise ValueError(
                    "Mini2 Scanner map imports are not available for "
                    "Below Zero; choose a Full Terrain map import."
                )
    generate, delete, invalidate, auto, conditional = [], [], [], [], []
    seen_generate, seen_delete = set(), set()

    def add_generate(kind, identity, reason):
        key = (kind, identity)
        if key in seen_generate:
            return
        seen_generate.add(key)
        generate.append(
            {"kind": kind, "id": identity, "key": result_key(kind, identity),
             "reason": reason}
        )
        if reason != "requested":
            auto.append({"kind": kind, "id": identity, "reason": reason})

    def add_delete(kind, identity, grid_id, reason, bucket=None):
        key = (kind, identity, grid_id)
        if key in seen_delete:
            return
        seen_delete.add(key)
        (bucket if bucket is not None else delete).append(
            {"kind": kind, "id": identity, "grid_id": grid_id,
             "key": result_key(kind, identity, grid_id), "reason": reason}
        )

    if action == "delete":
        for entry in requested:
            kind, identity = entry["kind"], entry["id"]
            add_delete(kind, identity, entry.get("grid_id"), "requested")
            if kind == "mesh":
                # Bindings and mesh-depth belong to that exact mesh.
                if artifact_path(root, "mapping", identity).exists():
                    add_delete("mapping", identity, None, "mesh deleted")
                for mesh_id, grid_id in existing_mesh_depth(root):
                    if mesh_id == identity:
                        add_delete("mesh-depth", mesh_id, grid_id, "mesh deleted")
            elif kind == "grids":
                for mesh_id, grid_id in existing_mesh_depth(root):
                    if grid_id == identity:
                        add_delete("mesh-depth", mesh_id, grid_id, "grid deleted")
            # Deleting the palette keeps mappings (they rebind when a
            # palette with the same material types returns); deleting
            # a mapping removes only its bindings.
    else:
        if any(e["kind"] == "mesh-depth" for e in requested):
            raise ValueError(
                "Mesh Depth is generated by Atlas itself, not imported"
            )
        regenerate = spec["regenerate_dependents"]
        wanted = {(e["kind"], e["id"]) for e in requested}

        def wants(kind, identity):
            return (kind, identity) in wanted

        def should_generate(kind, identity):
            if wants(kind, identity):
                return action == "reimport" or not ready(root, kind, identity)
            return not ready(root, kind, identity)

        # Mappings first: they auto-include their exact mesh + palette.
        for entry in requested:
            if entry["kind"] != "mapping":
                continue
            identity = entry["id"]
            mesh_rebuilt = wants("mesh", identity) and should_generate(
                "mesh", identity
            )
            if should_generate("mesh", identity):
                add_generate(
                    "mesh", identity,
                    "requested" if wants("mesh", identity)
                    else "mapping dependency",
                )
            if should_generate("palette", "palette"):
                add_generate(
                    "palette", "palette",
                    "requested" if wants("palette", "palette")
                    else "mapping dependency",
                )
            if (
                action == "reimport"
                or mesh_rebuilt
                or not ready(root, "mapping", identity)
            ):
                add_generate("mapping", identity, "requested")
        for entry in requested:
            kind, identity = entry["kind"], entry["id"]
            if kind == "mapping":
                continue
            if should_generate(kind, identity):
                add_generate(kind, identity, "requested")
        # Dependents of a rebuilt mesh/grid/palette.
        rebuilt_meshes = [e["id"] for e in generate if e["kind"] == "mesh"]
        rebuilt_grids = [e["id"] for e in generate if e["kind"] == "grids"]
        palette_rebuilt = any(e["kind"] == "palette" for e in generate)
        for identity in rebuilt_meshes:
            if ("mapping", identity) in seen_generate:
                continue
            if artifact_path(root, "mapping", identity).exists():
                if regenerate:
                    # Regenerating a mapping also needs the palette.
                    if should_generate("palette", "palette"):
                        add_generate("palette", "palette", "mapping dependency")
                    add_generate("mapping", identity, "mesh reimport")
                else:
                    add_delete(
                        "mapping", identity, None,
                        "mesh reimport without dependent regeneration",
                        bucket=invalidate,
                    )
            for mesh_id, grid_id in existing_mesh_depth(root):
                if mesh_id == identity:
                    add_delete(
                        "mesh-depth", mesh_id, grid_id, "mesh reimport",
                        bucket=invalidate,
                    )
        for identity in rebuilt_grids:
            for mesh_id, grid_id in existing_mesh_depth(root):
                if grid_id == identity:
                    add_delete(
                        "mesh-depth", mesh_id, grid_id, "grid reimport",
                        bucket=invalidate,
                    )
        # Palette reimport invalidates mappings only when the material
        # type ids change; that is decided after extraction, so the
        # plan records the conditional check explicitly.
        conditional = []
        if palette_rebuilt:
            for option in OPTIONS:
                identity = option["id"]
                if ("mapping", identity) in seen_generate:
                    continue
                if artifact_path(root, "mapping", identity).exists():
                    conditional.append(
                        {"kind": "mapping", "id": identity,
                         "key": result_key("mapping", identity),
                         "reason": "palette material types changed"}
                    )

    groups = {}
    for entry in generate:
        if entry["kind"] in ("grids", "mesh"):
            source = BY_ID[entry["id"]]["source"]
            group = groups.setdefault(source, {"grids": [], "meshes": []})
            group["grids" if entry["kind"] == "grids" else "meshes"].append(
                entry["id"]
            )
    return {
        "action": action,
        "requested": requested,
        "regenerate_dependents": spec["regenerate_dependents"],
        "generate": generate,
        "delete": delete,
        "invalidate": invalidate,
        "conditional_invalidate": conditional if action != "delete" else [],
        "auto_included": auto,
        "groups": groups,
        "requires_world_seed": any(
            entry["kind"] in ("grids", "mesh") for entry in generate
        ),
        "palette_overlaps_terrain": any(
            entry["kind"] == "palette" for entry in generate
        )
        and bool(groups),
    }


def status(root):
    """Artifact status from actual files; migrates legacy data first."""
    root = Path(root)
    migration = migrate(root)
    result = {"artifacts": [], "migration": migration}
    for option in OPTIONS:
        identity = option["id"]
        if identity in GRID_IDS:
            result["artifacts"].append(_status_entry(root, "grids", identity))
        result["artifacts"].append(_status_entry(root, "mesh", identity))
        result["artifacts"].append(_status_entry(root, "mapping", identity))
    result["artifacts"].append(_status_entry(root, "palette", "palette"))
    for mesh_id, grid_id in existing_mesh_depth(root):
        result["artifacts"].append(
            _status_entry(root, "mesh-depth", mesh_id, grid_id)
        )
    return result


def _status_entry(root, kind, identity, grid_id=None):
    folder = artifact_path(root, kind, identity, grid_id)
    doc = _read_json(folder / "artifact.json", {}) or {}
    entry = {
        "kind": kind,
        "id": identity,
        "key": result_key(kind, identity, grid_id),
        "ready": ready(root, kind, identity, grid_id),
        "bytes": doc.get("bytes", 0) if folder.exists() else 0,
        "updated_at": doc.get("updated_at"),
        "source_fingerprint": doc.get("source_fingerprint"),
    }
    if grid_id is not None:
        entry["grid_id"] = grid_id
    if identity in BY_ID:
        option = BY_ID[identity]
        entry.update(
            source=option["source"],
            label=label(option),
            cell_metres=option["cell_metres"],
            raster_resolution=option["raster_resolution"],
            detail_numerator=option["detail_numerator"],
            detail_denominator=option["detail_denominator"],
        )
    for field in ("palette_fingerprint", "material_type_ids", "mesh_signature"):
        if doc.get(field) is not None:
            entry[field] = doc[field]
    return entry


def _migration_path(root):
    return artifacts_root(root) / "migration.json"


def _read_migration(root):
    doc = _read_json(_migration_path(root), {}) or {}
    if not isinstance(doc, dict):
        doc = {}
    doc.setdefault("version", 1)
    doc.setdefault("migrated", [])
    doc.setdefault("suppressed", [])
    doc.setdefault("ambiguous", [])
    doc.setdefault("conflicts", [])
    doc.setdefault("errors", [])
    return doc


def _write_migration(root, doc):
    base = artifacts_root(root)
    sections.ensure_dir(base, parents=True, exist_ok=True)
    doc["updated_at"] = time.time()
    temporary = base / (".migration-" + uuid.uuid4().hex + ".json")
    temporary.write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
    temporary.replace(_migration_path(root))


def _suppressed_keys(doc):
    return {
        entry.get("key") if isinstance(entry, dict) else entry
        for entry in doc.get("suppressed", [])
    }


def suppress(root, kind, identity=None, grid_id=None):
    doc = _read_migration(root)
    key = result_key(kind, identity, grid_id)
    if key not in _suppressed_keys(doc):
        doc["suppressed"].append(
            {"key": key, "kind": kind, "id": identity, "grid_id": grid_id,
             "deleted_at": time.time()}
        )
        _write_migration(root, doc)
    return doc


def unsuppress(root, kind, identity=None, grid_id=None):
    doc = _read_migration(root)
    key = result_key(kind, identity, grid_id)
    kept = [
        entry for entry in doc["suppressed"]
        if (entry.get("key") if isinstance(entry, dict) else entry) != key
    ]
    if len(kept) != len(doc["suppressed"]):
        doc["suppressed"] = kept
        _write_migration(root, doc)
    return doc


def _safe_tree(path):
    path = Path(path)
    if path.is_symlink() or (
        path.exists() and any(p.is_symlink() for p in path.rglob("*"))
    ):
        raise ValueError("Map artifact contains a symbolic link: " + str(path))


def activate(stage, target):
    """Swap a staged artifact into place, restoring the old one on failure."""
    stage, target = Path(stage), Path(target)
    sections.ensure_dir(target.parent, parents=True, exist_ok=True)
    _safe_tree(target)
    backup = target.parent / ("." + target.name + ".previous-" + uuid.uuid4().hex)
    if target.exists():
        target.replace(backup)
    try:
        try:
            stage.replace(target)
        except OSError:
            # Staging in scratch may sit on another volume.
            _copy_tree_linked(stage, target)
            shutil.rmtree(stage)
    except BaseException:
        if target.exists():
            shutil.rmtree(target, ignore_errors=True)
        if backup.exists():
            backup.replace(target)
        raise
    if backup.exists():
        shutil.rmtree(backup)


def _link_or_copy(source, destination):
    sections.ensure_dir(destination.parent, parents=True, exist_ok=True)
    try:
        os.link(source, destination)
    except OSError:
        shutil.copy2(source, destination)


def _copy_tree_linked(source, destination):
    source, destination = Path(source), Path(destination)
    for path in sorted(source.rglob("*")):
        relative = path.relative_to(source)
        if path.is_dir():
            sections.ensure_dir(destination / relative, parents=True, exist_ok=True)
        elif path.is_file():
            _link_or_copy(path, destination / relative)


def _copy_named(source, destination, names):
    for name in names:
        _link_or_copy(Path(source) / name, Path(destination) / name)


def _verify_copy(source_files, stage):
    """Every staged file must match its legacy source size and hash."""
    for relative, source in source_files.items():
        staged = Path(stage) / relative
        if not staged.is_file():
            raise ValueError("Migration lost " + relative)
        if staged.stat().st_size != Path(source).stat().st_size:
            raise ValueError("Migration size mismatch: " + relative)
        if _sha256(staged) != _sha256(source):
            raise ValueError("Migration hash mismatch: " + relative)


def _stage_artifact(root, kind, identity, grid_id, build, fingerprint=None,
                    migrated_from=None, lock=None, stage_parent=None):
    """Build an artifact in staging, describe it, then activate it.

    With ``lock`` (the importer's publish lock) staging lives in
    ``stage_parent`` outside the dataset and only the final swap
    serialises with addon publication, which renames the whole
    map-artifacts tree into its ready dataset.
    """
    target = artifact_path(root, kind, identity, grid_id)
    parent = Path(stage_parent) if stage_parent is not None else target.parent
    sections.ensure_dir(parent, parents=True, exist_ok=True)
    stage = parent / ("." + target.name + ".ready-" + uuid.uuid4().hex)
    sections.ensure_dir(stage, parents=True)
    try:
        build(stage)
        doc = describe(
            stage, kind, identity, grid_id,
            fingerprint=fingerprint, migrated_from=migrated_from,
        )
        with lock if lock is not None else contextlib.nullcontext():
            activate(stage, target)
            unsuppress(root, kind, identity, grid_id)
        return doc
    finally:
        if stage.exists():
            shutil.rmtree(stage, ignore_errors=True)


def _split_colours(colours, palette_stage=None, mapping_stage=None):
    """Split a legacy terrain-colours folder into palette and mapping.

    Returns (palette_index, mapping_index). Palette keeps materials
    and PNGs only; mapping keeps bindings and sampling reports only.
    """
    colours = Path(colours)
    doc = _read_json(colours / "index.json", {}) or {}
    materials = doc.get("materials") or []
    if not materials:
        raise ValueError("Terrain colours contain no material palette")
    palette = None
    if palette_stage is not None:
        palette_stage = Path(palette_stage)
        sections.ensure_dir(palette_stage, parents=True, exist_ok=True)
        for image in sorted(colours.glob("*.png")):
            _link_or_copy(image, palette_stage / image.name)
        palette = palette_index(colours)
        # Fingerprint over the staged PNGs, identical contents.
        palette["palette_fingerprint"] = palette_fingerprint(
            materials, palette_stage
        )
        (palette_stage / "index.json").write_text(
            json.dumps(palette, indent=2) + "\n", encoding="utf-8"
        )
    else:
        palette = palette_index(colours)
    mapping = None
    if mapping_stage is not None:
        if not _has_content(colours / "vertex-types.bin"):
            raise ValueError("Terrain colours contain no material bindings")
        mapping_stage = Path(mapping_stage)
        sections.ensure_dir(mapping_stage, parents=True, exist_ok=True)
        _link_or_copy(
            colours / "vertex-types.bin", mapping_stage / "vertex-types.bin"
        )
        for name in ("material-sampling.json", "material-sampling-index.json"):
            if (colours / name).is_file():
                _link_or_copy(colours / name, mapping_stage / name)
        if (colours / "tiles").is_dir():
            _copy_tree_linked(colours / "tiles", mapping_stage / "tiles")
        mapping = {
            "version": 1,
            "vertex_count": doc.get("vertex_count"),
            "index_count": doc.get("index_count"),
            "geometry_signature": doc.get("geometry_signature"),
            "source_mesh_sha256": doc.get("source_mesh_sha256"),
            "palette_fingerprint": palette["palette_fingerprint"],
            "material_type_ids": palette["material_type_ids"],
        }
        (mapping_stage / "index.json").write_text(
            json.dumps(mapping, indent=2) + "\n", encoding="utf-8"
        )
    return palette, mapping


def _core_identity(root):
    """Prove the core terrain's catalogue identity, or return None.

    Proof needs the manifest terrain source, the mesh detail from the
    mesh index tile records, and the raster width; any missing or
    contradictory piece leaves the core ambiguous and unmigrated.
    """
    manifest = _read_json(Path(root) / "manifest.json", {}) or {}
    terrain = manifest.get("terrain") or {}
    source_name = str(terrain.get("source") or "")
    if "CompiledOctreesCache" in source_name:
        source = "full"
    elif "Mini2" in source_name or "WorldMeshes" in source_name:
        source = "mini2"
    else:
        return None, "core terrain source is not recorded"
    index = _mesh_index(root)
    detail = index.get("detail_metres")
    if detail is None:
        tiles = index.get("tiles") or []
        details = {tile.get("cell_metres") for tile in tiles if isinstance(tile, dict)}
        detail = details.pop() if len(details) == 1 else None
    metadata = _read_json(Path(root) / "metadata.json", {}) or {}
    width = metadata.get("width") or terrain.get("resolution")
    matches = [
        option for option in OPTIONS
        if option["source"] == source
        and detail is not None
        and abs(option["cell_metres"] - detail) < 1e-9
        and option["raster_resolution"] == width
    ]
    if len(matches) != 1:
        return None, (
            f"core detail {detail!r} at raster {width!r} does not prove "
            "one catalogue entry"
        )
    return matches[0], None


def migrate(root, fingerprint=None, lock=None, stage_parent=None):
    """Migrate legacy profile/core map data into artifacts, idempotently.

    Legacy folders are retained. A failure migrating one artifact
    leaves that artifact absent (legacy fallback) and is recorded;
    it never blocks the others. Suppressed (deleted) artifacts are
    not resurrected.
    """
    root = Path(root)
    doc = _read_migration(root)
    suppressed = _suppressed_keys(doc)
    changed = False

    def note(bucket, entry):
        nonlocal changed
        if entry not in doc[bucket]:
            doc[bucket].append(entry)
            changed = True

    # (identity, folder, origin label, profile record)
    sources = []
    for option in OPTIONS:
        folder = root / "map-imports" / option["id"]
        if folder.is_dir():
            record = _read_json(folder / "profile.json", {}) or {}
            if record.get("id") not in (None, option["id"]):
                note("ambiguous", {
                    "source": f"map-imports/{option['id']}",
                    "reason": "profile record names another map import",
                })
                continue
            sources.append((option["id"], folder, f"map-imports/{option['id']}",
                            record))
    core_option, core_reason = (None, None)
    if (root / "mesh3d").is_dir() or (root / "depth-surface.bin").is_file():
        core_option, core_reason = _core_identity(root)
        if core_option is None:
            note("ambiguous", {"source": "core", "reason": core_reason})
        else:
            sources.append((core_option["id"], root, "core", {}))

    palette_candidates = []
    for identity, folder, origin, record in sources:
        source_fingerprint = record.get("source_fingerprint") or fingerprint
        jobs = []
        if identity in GRID_IDS and all(
            _has_content(folder / name) for name in GRID_FILES
        ):
            jobs.append(("grids", identity, None))
        if mesh_ready(folder):
            jobs.append(("mesh", identity, None))
        colours = folder / "terrain-colours"
        if _has_content(colours / "index.json"):
            palette_candidates.append((identity, folder, origin))
            if _has_content(colours / "vertex-types.bin"):
                jobs.append(("mapping", identity, None))
        sidecar = folder / "mesh-depth"
        if _has_content(sidecar / "manifest.json"):
            jobs.append(("mesh-depth", identity, grid_id_for(identity)))
        for kind, ident, grid_id in jobs:
            key = result_key(kind, ident, grid_id)
            if key in suppressed or ready(root, kind, ident, grid_id):
                continue
            target = artifact_path(root, kind, ident, grid_id)
            if target.exists() and any(target.iterdir()):
                note("conflicts", {
                    "key": key, "source": origin,
                    "reason": "artifact folder exists but is not ready; "
                              "left untouched",
                })
                continue
            try:
                _migrate_one(
                    root, kind, ident, grid_id, folder, origin,
                    source_fingerprint, lock=lock,
                    stage_parent=stage_parent,
                )
                note("migrated", {
                    "key": key, "kind": kind, "id": ident,
                    "grid_id": grid_id, "from": origin,
                })
            except Exception as error:  # legacy fallback stays live
                note("errors", {"key": key, "source": origin,
                                "error": str(error)})

    # Palette: one shared artifact from the first valid candidate;
    # differing later palettes are conflicts, never silent overwrites.
    if (
        palette_candidates
        and result_key("palette") not in suppressed
        and not ready(root, "palette")
    ):
        chosen = None
        for identity, folder, origin in palette_candidates:
            try:
                candidate = palette_index(folder / "terrain-colours")
            except Exception:
                continue
            if not candidate["materials"]:
                continue
            if chosen is None:
                chosen = (identity, folder, origin, candidate)
            elif (
                candidate["palette_fingerprint"]
                != chosen[3]["palette_fingerprint"]
            ):
                note("conflicts", {
                    "key": result_key("palette"), "source": origin,
                    "reason": "legacy palette differs from "
                              + chosen[2] + "; kept the first",
                })
        if chosen is not None and not ready(root, "palette"):
            identity, folder, origin, _candidate = chosen
            try:
                _migrate_one(root, "palette", "palette", None, folder,
                             origin, fingerprint, lock=lock,
                             stage_parent=stage_parent)
                note("migrated", {
                    "key": result_key("palette"), "kind": "palette",
                    "id": "palette", "grid_id": None, "from": origin,
                })
            except Exception as error:
                note("errors", {"key": result_key("palette"),
                                "source": origin, "error": str(error)})
    if changed or not _migration_path(root).exists():
        if root.is_dir():
            with lock if lock is not None else contextlib.nullcontext():
                _write_migration(root, doc)
    return doc


def _migrate_one(root, kind, identity, grid_id, folder, origin, fingerprint,
                 lock=None, stage_parent=None):
    folder = Path(folder)
    if kind == "grids":
        def build(stage):
            copied = {}
            for name in GRID_FILES:
                _link_or_copy(folder / name, stage / name)
                copied[name] = folder / name
            _verify_copy(copied, stage)
            if not grids_ready(stage, identity):
                raise ValueError("Migrated grids are incomplete")
    elif kind == "mesh":
        def build(stage):
            _copy_tree_linked(folder / "mesh3d", stage / "mesh3d")
            copied = {
                p.relative_to(folder).as_posix(): p
                for p in (folder / "mesh3d").rglob("*") if p.is_file()
            }
            _verify_copy(copied, stage)
            if not mesh_ready(stage):
                raise ValueError("Migrated mesh is incomplete")
    elif kind == "palette":
        def build(stage):
            _split_colours(folder / "terrain-colours", palette_stage=stage)
            if not palette_ready(stage):
                raise ValueError("Migrated palette is incomplete")
    elif kind == "mapping":
        def build(stage):
            _palette, mapping = _split_colours(
                folder / "terrain-colours", mapping_stage=stage
            )
            mesh = folder / "mesh3d/terrain.bin"
            if mapping.get("source_mesh_sha256") != _sha256(mesh):
                raise ValueError(
                    "Legacy bindings belong to another mesh; not migrated"
                )
            if mapping.get("geometry_signature") not in (
                None, geometry_signature(mesh)
            ):
                raise ValueError("Legacy binding geometry signature mismatch")
            if not mapping_ready(stage):
                raise ValueError("Migrated mapping is incomplete")
    elif kind == "mesh-depth":
        def build(stage):
            _copy_tree_linked(folder / "mesh-depth", stage)
            copied = {
                p.relative_to(folder / "mesh-depth").as_posix(): p
                for p in (folder / "mesh-depth").rglob("*") if p.is_file()
            }
            _verify_copy(copied, stage)
            if not mesh_depth_ready(stage, identity, grid_id):
                raise ValueError("Migrated Mesh Depth does not match its "
                                 "mesh/grid identity")
            manifest = _read_json(stage / "manifest.json", {}) or {}
            mesh = folder / "mesh3d/terrain.bin"
            if (
                manifest.get("mesh_signature")
                and mesh.is_file()
                and manifest["mesh_signature"] != geometry_signature(mesh)
            ):
                raise ValueError("Mesh Depth signature belongs to another mesh")
    else:
        raise ValueError("Unknown map artifact kind: " + str(kind))
    return _stage_artifact(
        root, kind, identity, grid_id, build,
        fingerprint=fingerprint, migrated_from=origin,
        lock=lock, stage_parent=stage_parent,
    )


def delete_artifacts(root, spec, emit=None):
    """Execute a delete plan surgically and record suppressions."""
    root = Path(root)
    migrate(root)
    planned = plan(root, spec)
    if planned["action"] != "delete":
        raise ValueError("delete_artifacts needs a delete spec")
    removed = []
    for entry in planned["delete"]:
        folder = artifact_path(
            root, entry["kind"], entry["id"], entry["grid_id"]
        )
        _safe_tree(folder)
        if folder.exists():
            shutil.rmtree(folder)
        suppress(root, entry["kind"], entry["id"], entry["grid_id"])
        removed.append(entry["key"])
        if emit is not None:
            emit(
                event="import-option-result",
                stage="map-artifacts",
                option=entry["key"],
                status="succeeded",
                message=f"Deleted {entry['key']}",
            )
    return {"plan": planned, "deleted": removed}


def _fingerprint(importer):
    marker = Path(importer.scratch) / "source-fingerprint.json"
    return _sha256(marker) if marker.is_file() else None


def execute(importer, spec, seed_dir=None, palette_event=None,
            palette_errors=None):
    """Import/reimport/delete artifacts through the importer's generators.

    Generation is grouped by source: one source triangle generation
    feeds every selected grid/mesh of that source. Palette extraction
    overlaps terrain; mapping sampling runs after its mesh and palette
    are active. ``seed_dir`` supplies world seed files when the caller
    already generated them in this run (full setup); otherwise missing
    seed files auto-import the world section first.
    """
    from import_game import emit, validate_view_mesh

    root = Path(importer.output)
    scanner = bool(getattr(importer.profile, "scanner_terrain", True))
    fingerprint = _fingerprint(importer)
    import threading

    lock = importer.__dict__.setdefault("_publish_lock", threading.Lock())
    stage_parent = Path(importer.scratch)
    migrate(root, fingerprint=fingerprint, lock=lock,
            stage_parent=stage_parent)
    planned = plan(root, spec, scanner=scanner, allow_empty=True)
    emit(
        event="map-artifact-plan",
        stage="map-artifacts",
        message="Map artifact plan: " + json.dumps(
            {
                "action": planned["action"],
                "generate": [e["key"] for e in planned["generate"]],
                "delete": [e["key"] for e in planned["delete"]],
                "invalidate": [e["key"] for e in planned["invalidate"]],
                "conditional_invalidate": [
                    e["key"] for e in planned["conditional_invalidate"]
                ],
                "auto_included": planned["auto_included"],
                "groups": planned["groups"],
            },
            sort_keys=True,
        ),
        plan=planned,
        progress=None,
    )
    if planned["action"] == "delete":
        return delete_artifacts(root, spec, emit=emit)

    succeeded, failed = set(), {}

    def result(kind, identity, ok, detail="", grid_id=None):
        key = result_key(kind, identity, grid_id)
        if ok:
            succeeded.add(key)
        else:
            failed[key] = detail
        emit(
            event="import-option-result",
            stage="map-artifacts",
            option=key,
            status="succeeded" if ok else "failed",
            message=f"Imported {key}" if ok else f"Failed Import: {key}",
            detail=str(detail)[:4096],
        )

    def measured(kind, identity, doc, seconds):
        emit(
            event="map-artifact-measured",
            stage="map-artifacts",
            message=(
                f"Map artifact {result_key(kind, identity)}: "
                f"{doc['bytes']:,} bytes in {seconds:.1f}s"
            ),
            option=result_key(kind, identity),
            bytes=doc["bytes"],
            seconds=seconds,
            progress=None,
        )

    generate = planned["generate"]
    if not generate:
        for entry in planned["requested"]:
            result(entry["kind"], entry["id"], True)
        return {"plan": planned, "succeeded": sorted(succeeded), "failed": {}}

    # World seed prerequisites, auto-imported when standalone.
    seed_dir = Path(seed_dir) if seed_dir is not None else root
    needed = set()
    for entry in generate:
        if entry["kind"] == "grids":
            needed.update(SEED_FILES)
        elif entry["kind"] == "mesh":
            needed.update(MESH_SEED_FILES)
        elif entry["kind"] == "mapping":
            needed.add("metadata.json")
    if needed and not all((seed_dir / name).is_file() for name in needed):
        if seed_dir != root:
            raise ValueError(
                "Map artifact generation is missing world seed files: "
                + ", ".join(
                    name for name in sorted(needed)
                    if not (seed_dir / name).is_file()
                )
            )
        importer.ensure_world_seed()
        missing = [name for name in sorted(needed)
                   if not (root / name).is_file()]
        if missing:
            raise ValueError(
                "Import core map data before map artifacts: missing "
                + ", ".join(missing)
            )

    palette_state = {}

    def terrain_branch():
        errors = []
        for source, group in planned["groups"].items():
            importer.check_cancel()
            stage_root = Path(importer.scratch) / (
                "map-artifacts-" + source + "-" + uuid.uuid4().hex
            )
            started = time.monotonic()
            try:
                staged = importer.generate_source_group(
                    source, group["grids"], group["meshes"],
                    seed_dir, stage_root,
                )
                for identity in group["grids"]:
                    folder = staged[("grids", identity)]
                    if not grids_ready(folder, identity):
                        raise ValueError(
                            f"{label(BY_ID[identity])} grids did not "
                            "generate completely"
                        )
                    doc = _stage_artifact(
                        root, "grids", identity, None,
                        lambda stage, folder=folder: _copy_named(
                            folder, stage, GRID_FILES
                        ),
                        fingerprint=fingerprint, lock=lock,
                        stage_parent=stage_parent,
                    )
                    measured("grids", identity, doc,
                             time.monotonic() - started)
                    result("grids", identity, True)
                for identity in group["meshes"]:
                    folder = staged[("mesh", identity)]
                    validate_view_mesh(folder / "mesh3d")
                    if not mesh_ready(folder):
                        raise ValueError(
                            f"{label(BY_ID[identity])} mesh did not "
                            "generate completely"
                        )
                    doc = _stage_artifact(
                        root, "mesh", identity, None,
                        lambda stage, folder=folder: _copy_tree_linked(
                            folder / "mesh3d", stage / "mesh3d"
                        ),
                        fingerprint=fingerprint, lock=lock,
                        stage_parent=stage_parent,
                    )
                    measured("mesh", identity, doc,
                             time.monotonic() - started)
                    result("mesh", identity, True)
            except BaseException as error:
                if importer.user_cancelled():
                    raise
                errors.append(error)
                for identity in group["grids"]:
                    if result_key("grids", identity) not in succeeded:
                        result("grids", identity, False, error)
                for identity in group["meshes"]:
                    if result_key("mesh", identity) not in succeeded:
                        result("mesh", identity, False, error)
            finally:
                if stage_root.exists():
                    shutil.rmtree(stage_root, ignore_errors=True)
        if errors:
            raise errors[0]

    def palette_branch():
        started = time.monotonic()
        if palette_event is not None:
            # Full setup already overlaps palette extraction with the
            # core map branches; wait for that extraction here.
            palette_event.wait()
            importer.check_cancel()
            if palette_errors:
                raise palette_errors[0]
            colours = Path(importer.build) / "data/terrain-colours"
        else:
            colours = Path(importer.terrain_colour_materials())
        doc = _stage_artifact(
            root, "palette", "palette", None,
            lambda stage: _split_colours(colours, palette_stage=stage),
            fingerprint=fingerprint, lock=lock,
            stage_parent=stage_parent,
        )
        if not palette_ready(artifact_path(root, "palette")):
            raise ValueError("Texture palette did not generate completely")
        palette_state["type_ids"] = doc.get("material_type_ids")
        measured("palette", "palette", doc, time.monotonic() - started)
        result("palette", "palette", True)

    branches = []
    if planned["groups"]:
        branches.append(("map-artifacts-terrain", terrain_branch))
    if any(entry["kind"] == "palette" for entry in generate):
        branches.append(("map-artifacts-palette", palette_branch))
    try:
        if len(branches) > 1 and palette_event is None:
            importer.parallel_stages(branches)
        else:
            for _name, run in branches:
                run()
    except BaseException as error:
        for entry in generate:
            key = entry["key"]
            if key not in succeeded and key not in failed:
                result(entry["kind"], entry["id"], False, error)
        error.artifact_failed = sorted(failed)
        raise

    # Palette material-type change invalidates dependent mappings
    # explicitly; an unchanged type set keeps them.
    if "type_ids" in palette_state:
        for entry in planned["conditional_invalidate"]:
            mapping_doc = _read_json(
                artifact_path(root, "mapping", entry["id"]) / "index.json",
                {},
            ) or {}
            if mapping_doc.get("material_type_ids") in (
                None,
                palette_state["type_ids"],
            ):
                continue
            folder = artifact_path(root, "mapping", entry["id"])
            with lock:
                _safe_tree(folder)
                if folder.exists():
                    shutil.rmtree(folder)
                suppress(root, "mapping", entry["id"])
            result(
                "mapping", entry["id"], False,
                "Invalidated: palette material types changed; "
                "import the mapping again",
            )

    # Explicit invalidations from the plan (never silent).
    for entry in planned["invalidate"]:
        folder = artifact_path(
            root, entry["kind"], entry["id"], entry["grid_id"]
        )
        _safe_tree(folder)
        if folder.exists():
            shutil.rmtree(folder)
        suppress(root, entry["kind"], entry["id"], entry["grid_id"])
        result(
            entry["kind"], entry["id"], False,
            "Invalidated: " + entry["reason"],
            grid_id=entry["grid_id"],
        )

    # Mapping sampling after mesh + palette are active. In setup the
    # palette extraction branch may still be writing the shared
    # terrain-colours folder even when the palette artifact itself
    # needed no regeneration; sampling resets that folder, so wait.
    if palette_event is not None and any(
        entry["kind"] == "mapping" for entry in generate
    ):
        palette_event.wait()
        importer.check_cancel()
    for entry in generate:
        if entry["kind"] != "mapping":
            continue
        identity = entry["id"]
        started = time.monotonic()
        stage_root = Path(importer.scratch) / (
            "map-artifact-mapping-" + identity + "-" + uuid.uuid4().hex
        )
        try:
            importer.check_cancel()
            staged = importer.sample_mapping(
                identity,
                artifact_path(root, "mesh", identity),
                artifact_path(root, "palette"),
                seed_dir,
                stage_root,
            )
            if not mapping_ready(staged, root, identity):
                # source_mesh_sha256 is checked against the active
                # mesh; a mismatch here means sampling bound another
                # geometry and must not publish.
                raise ValueError(
                    f"{label(BY_ID[identity])} texture mapping does not "
                    "match its mesh or palette"
                )
            doc = _stage_artifact(
                root, "mapping", identity, None,
                lambda stage, staged=staged: _copy_tree_linked(staged, stage),
                fingerprint=fingerprint, lock=lock,
                stage_parent=stage_parent,
            )
            measured("mapping", identity, doc, time.monotonic() - started)
            result("mapping", identity, True)
        except BaseException as error:
            if not importer.user_cancelled():
                result("mapping", identity, False, error)
            error.artifact_failed = sorted(failed)
            raise
        finally:
            if stage_root.exists():
                shutil.rmtree(stage_root, ignore_errors=True)

    for entry in planned["requested"]:
        key = result_key(entry["kind"], entry["id"])
        if key not in succeeded and key not in failed:
            # Requested and already ready: not regenerated.
            result(entry["kind"], entry["id"], True)
    return {
        "plan": planned,
        "succeeded": sorted(succeeded),
        "failed": failed,
    }
