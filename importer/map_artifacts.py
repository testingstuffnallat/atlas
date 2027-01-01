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

Every artifact folder carries ``artifact.json`` describing its kind, id,
source/detail, measured bytes, per-file sizes and hashes, and the
fingerprints that bind it to its inputs. Readiness is always derived
from the files on disk (existence, sizes, manifest identity), never
from ``artifact.json`` claims alone.

Rust owns artifact status/plan/delete; Python generation helpers
here describe staged artifacts and split palette/mapping outputs.
"""

from __future__ import annotations

import concurrent.futures
import hashlib
import json
import os
import shutil
import struct
import time
from pathlib import Path

import fs_ops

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
OS_METADATA_NAMES = frozenset({
    ".DS_Store", ".localized", "Icon\r", ".fseventsd",
    ".Spotlight-V100", ".Trashes", ".TemporaryItems", "Thumbs.db",
    "ehthumbs.db", "desktop.ini", "$RECYCLE.BIN",
    "System Volume Information",
})


def _is_os_metadata(path):
    return (
        path.name in OS_METADATA_NAMES
        or path.name.startswith(".atlas-write-check-")
        or path.name.startswith("._")
    )


def _artifact_file_paths(folder):
    return sorted(
        path for path in Path(folder).rglob("*")
        if path.is_file()
        and path.name != "artifact.json"
        and not _is_os_metadata(path)
    )
_KIND_FOLDER = {
    "grids": "grids",
    "mesh": "meshes",
    "palette": "palette",
    "mapping": "mappings",
    "mesh-depth": "mesh-depth",
}


def label(option):
    """User-facing source label; Full Terrain replaces Full Mesh."""
    source = "Full Terrain" if option["source"] == "full" else "Scanner Terrain"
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


def mapping_allowed(identity):
    """Texture mapping is disabled for Scanner Terrain meshes.

    Existing Scanner Terrain mapping folders are retained (status still reports
    them and an explicit delete still removes them); they are never
    generated, migrated, regenerated or sampled again.
    """
    option = BY_ID.get(identity)
    return bool(option) and option["source"] == "full"


def validate_artifact_entry(entry, game_id=None, *, allow_mini2_mapping=False):
    """Fail closed on any artifact id outside the catalogue.

    A plan naming ``../../escape``, a non-grid grid, a palette with
    another id, or Mesh Depth without its Terrain Grid must never
    reach a filesystem path or a failure-record key.
    """
    if not isinstance(entry, dict):
        raise ValueError(f"Invalid map artifact: {entry!r}")
    kind, identity = entry.get("kind"), entry.get("id")
    if kind not in KINDS:
        raise ValueError("Unknown map data kind.")
    if kind == "palette":
        if identity != "palette":
            raise ValueError("Unknown Texture Palette.")
    elif kind == "grids":
        if identity not in GRID_IDS:
            raise ValueError("Unknown Terrain Grid.")
    elif identity not in BY_ID:
        raise ValueError("Unknown map data.")
    if kind == "mapping" and not mapping_allowed(identity) and not allow_mini2_mapping:
        raise ValueError("Scanner Terrain Texture Mapping is not available.")
    if kind == "mesh-depth":
        grid_id = entry.get("grid_id")
        if not grid_id:
            raise ValueError(
                "Mesh Depth requires a Terrain Grid; "
                "no grid was named in the import plan."
            )
        if grid_id not in GRID_IDS:
            raise ValueError("Unknown Terrain Grid.")
    elif entry.get("grid_id"):
        raise ValueError(f"Map artifact {kind}:{identity} must not name a grid")
    if game_id == "below-zero" and str(identity).startswith("mini2"):
        raise ValueError("Scanner Terrain is not available for Below Zero.")
    if game_id not in (None, "subnautica", "below-zero"):
        raise ValueError("Unknown game.")
    return entry


def _is_sha256(value):
    return (
        isinstance(value, str)
        and len(value) == 64
        and all(ch in "0123456789abcdef" for ch in value)
    )


def validate_mesh_depth_manifest(folder):
    """The sidecar manifest.json must name real, complete strips."""
    folder = Path(folder)
    manifest = _read_json(folder / "manifest.json")
    if not isinstance(manifest, dict):
        raise ValueError("Mesh Depth generation produced no valid sidecar manifest")
    resolution = manifest.get("resolution")
    strip_rows = manifest.get("strip_rows")
    strips = manifest.get("strips")
    if (
        not isinstance(resolution, int) or resolution <= 0
        or not isinstance(strip_rows, int) or not 0 < strip_rows <= resolution
        or not isinstance(strips, list) or not strips
        or len(strips) != -(-resolution // strip_rows)
    ):
        raise ValueError("Mesh Depth sidecar manifest is invalid")
    total = 0
    for index, strip in enumerate(strips):
        if not isinstance(strip, dict):
            raise ValueError("Mesh Depth sidecar manifest is invalid")
        name, rows, size = strip.get("file"), strip.get("rows"), strip.get("bytes")
        expected_rows = min(strip_rows, resolution - index * strip_rows)
        if (
            not isinstance(name, str) or not name
            or Path(name).is_absolute() or ".." in Path(name).parts
            or rows != expected_rows
            or not isinstance(size, int) or size <= 0
            or not _has_content(folder / name)
            or (folder / name).stat().st_size != size
        ):
            raise ValueError("Mesh Depth sidecar strips are missing or invalid")
        total += size
    if manifest.get("compressed_bytes") != total:
        raise ValueError("Mesh Depth sidecar size does not match its manifest")
    return manifest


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
    """FNV-1a 64 of terrain.bin only, matching the Rust
    `geometry_signature`. A different domain from the Mesh Depth
    sidecar manifest's `mesh_signature` (mesh index plus detail
    tiles); the two values are never comparable."""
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


def describe(folder, kind, identity=None, grid_id=None, fingerprint=None,
             migrated_from=None, game_id=None, extra=None, code_fingerprint=None):
    """Write artifact.json from the actual files; return the document.

    ``bytes`` and ``files`` cover every file except artifact.json
    itself. Hashing is parallel: mesh tiles are the bulk of an import
    and hashlib releases the GIL on large blocks.
    """
    folder = Path(folder)
    if kind == "palette" and identity is None:
        identity = "palette"
    entry = {"kind": kind, "id": identity}
    if grid_id:
        entry["grid_id"] = grid_id
    validate_artifact_entry(entry, game_id)
    if not folder.is_dir():
        raise ValueError(f"Artifact staging folder is missing: {folder}")
    paths = _artifact_file_paths(folder)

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
    if not files or sum(item["bytes"] for item in files) <= 0:
        raise ValueError(f"Artifact {kind}:{identity} staging is empty")
    empty = [item["path"] for item in files if item["bytes"] <= 0]
    if empty:
        raise ValueError(f"Artifact {kind}:{identity} staging has empty files: {empty[:10]}")
    option = BY_ID.get(identity) if identity else None
    doc = {
        "version": 1,
        "kind": kind,
        "id": identity or "palette",
        "bytes": sum(item["bytes"] for item in files),
        "files": files,
        "game_id": game_id,
        "source_fingerprint": fingerprint,
        "code_fingerprint": code_fingerprint,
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
        manifest = validate_mesh_depth_manifest(folder)
        doc["mesh_signature"] = manifest.get("mesh_signature")
        doc["resolution"] = manifest.get("resolution")
        extra = extra or {}
        for key in ("mesh_terrain_sha256", "grid_depth_sha256"):
            if not _is_sha256(extra.get(key)):
                raise ValueError(
                    f"Mesh Depth {identity}--{grid_id} requires {key} "
                    "from its published mesh/grid artifact"
                )
            doc[key] = extra[key]
    if extra:
        for key, value in extra.items():
            doc.setdefault(key, value)
    if migrated_from:
        doc["migrated_from"] = migrated_from
    (folder / "artifact.json").write_text(
        json.dumps(doc, indent=2) + "\n", encoding="utf-8"
    )
    return doc


def validate_artifact_manifest(folder, kind, identity=None, grid_id=None,
                               game_id=None, fingerprint=None, code_fingerprint=None):
    """Validate a staged artifact and its artifact.json before publish.

    The manifest is required, valid and nonempty; its kind, id,
    grid, game and source fingerprint must match the plan exactly,
    its file list must be the staged file set with matching sizes
    and SHA-256 records, and the kind's required content must be
    present. Anything else fails closed before the swap.
    """
    folder = Path(folder)
    if kind == "palette" and identity is None:
        identity = "palette"
    entry = {"kind": kind, "id": identity}
    if grid_id:
        entry["grid_id"] = grid_id
    validate_artifact_entry(entry, game_id)
    if not game_id or not fingerprint:
        raise ValueError(
            f"Artifact {kind}:{identity} has no game/source identity to publish under"
        )
    doc = _read_json(folder / "artifact.json")
    if not isinstance(doc, dict):
        raise ValueError(f"Artifact {kind}:{identity} manifest is missing or invalid")
    expected_id = f"{identity}--{grid_id}" if kind == "mesh-depth" else identity
    expected_grid = (
        identity if kind == "grids"
        else grid_id_for(identity) if kind == "mapping"
        else grid_id if kind == "mesh-depth"
        else None
    )
    if (
        doc.get("version") != 1
        or doc.get("kind") != kind
        or doc.get("id") != expected_id
        or doc.get("grid_id") != expected_grid
        or (kind == "mesh-depth" and doc.get("mesh_id") != identity)
        or doc.get("game_id") != game_id
        or doc.get("source_fingerprint") != fingerprint
        or (code_fingerprint is not None and doc.get("code_fingerprint") != code_fingerprint)
    ):
        raise ValueError(f"Artifact {kind}:{identity} manifest identity does not match")
    option = BY_ID.get(identity)
    if option is not None and (
        doc.get("source") != option["source"]
        or doc.get("detail_numerator") != option["detail_numerator"]
        or doc.get("detail_denominator") != option["detail_denominator"]
        or doc.get("raster_resolution") != option["raster_resolution"]
    ):
        raise ValueError(f"Artifact {kind}:{identity} manifest source does not match")
    files = doc.get("files")
    if not isinstance(files, list) or not files:
        raise ValueError(f"Artifact {kind}:{identity} manifest lists no files")
    listed = {}
    for item in files:
        if not isinstance(item, dict):
            raise ValueError(f"Artifact {kind}:{identity} manifest is invalid")
        name, size, digest = item.get("path"), item.get("bytes"), item.get("sha256")
        if (
            not isinstance(name, str) or not name or name == "artifact.json"
            or Path(name).is_absolute() or ".." in Path(name).parts
            or name in listed
            or not isinstance(size, int) or isinstance(size, bool) or size <= 0
            or not _is_sha256(digest)
            or not (folder / name).is_file()
            or (folder / name).stat().st_size != size
        ):
            raise ValueError(f"Artifact {kind}:{identity} manifest file list is invalid")
        listed[name] = item
    actual = {
        path.relative_to(folder).as_posix()
        for path in _artifact_file_paths(folder)
    }
    total = sum(item["bytes"] for item in files)
    if set(listed) != actual or total <= 0 or doc.get("bytes") != total:
        added = sorted(actual - set(listed))
        missing = sorted(set(listed) - actual)
        detail = []
        if added:
            detail.append("added " + ", ".join(added[:10]))
        if missing:
            detail.append("missing " + ", ".join(missing[:10]))
        if doc.get("bytes") != total:
            detail.append(
                f"manifest bytes {doc.get('bytes')} != listed bytes {total}"
            )
        suffix = f" ({'; '.join(detail)})" if detail else ""
        raise ValueError(
            f"Artifact {kind}:{identity} manifest does not match its files{suffix}"
        )
    if kind == "grids" and not grids_ready(folder, identity):
        raise ValueError(f"Terrain Grid {identity} staging is incomplete")
    if kind == "mesh":
        index = _mesh_index(folder)
        if not mesh_ready(folder) or not index.get("tiles"):
            raise ValueError(f"Terrain Mesh {identity} staging is incomplete")
    if kind == "palette":
        index = _read_json(folder / "index.json", {}) or {}
        materials = index.get("materials") or []
        if not materials or not doc.get("palette_fingerprint"):
            raise ValueError("Texture Palette staging is incomplete")
    if kind == "mapping":
        index = _read_json(folder / "index.json", {}) or {}
        if (
            not index.get("vertex_count") or not index.get("index_count")
            or not index.get("geometry_signature")
            or not _is_sha256(index.get("source_mesh_sha256"))
            or not _has_content(folder / "vertex-types.bin")
        ):
            raise ValueError(f"Texture Mapping {identity} staging is incomplete")
    if kind == "mesh-depth":
        validate_mesh_depth_manifest(folder)
        if not _is_sha256(doc.get("mesh_terrain_sha256")) or not _is_sha256(
            doc.get("grid_depth_sha256")
        ):
            raise ValueError(
                f"Mesh Depth {identity}--{grid_id} manifest lacks mesh/grid hashes"
            )
    return doc


def _link_or_copy(source, destination):
    fs_ops.ensure_dir(destination.parent, parents=True, exist_ok=True)
    try:
        os.link(source, destination)
    except OSError:
        shutil.copy2(source, destination)


def _copy_tree_linked(source, destination):
    source, destination = Path(source), Path(destination)
    for path in sorted(source.rglob("*")):
        relative = path.relative_to(source)
        if path.is_dir():
            fs_ops.ensure_dir(destination / relative, parents=True, exist_ok=True)
        elif path.is_file():
            _link_or_copy(path, destination / relative)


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
        fs_ops.ensure_dir(palette_stage, parents=True, exist_ok=True)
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
        fs_ops.ensure_dir(mapping_stage, parents=True, exist_ok=True)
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
