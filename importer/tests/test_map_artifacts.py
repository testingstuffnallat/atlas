import hashlib
import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))
import map_artifacts as artifacts


def make_colours(folder, terrain, types=(1,)):
    folder = Path(folder)
    (folder / "terrain-colours").mkdir(parents=True, exist_ok=True)
    colours = folder / "terrain-colours"
    (colours / "a.png").write_bytes(b"png-bytes")
    materials = [
        {"type": kind, "main": "a.png"} for kind in types
    ]
    (colours / "index.json").write_text(json.dumps({
        "version": 1,
        "materials": materials,
        "vertex_count": 3,
        "index_count": 3,
        "geometry_signature": artifacts.geometry_signature(terrain),
        "source_mesh_sha256": hashlib.sha256(
            terrain.read_bytes()
        ).hexdigest(),
    }))
    (colours / "vertex-types.bin").write_bytes(bytes([types[0]] * 3))
    (colours / "material-sampling.json").write_text("{}")
    return colours
def make_mesh(folder, detail=4.0):
    folder = Path(folder)
    (folder / "mesh3d").mkdir(parents=True, exist_ok=True)
    terrain = folder / "mesh3d/terrain.bin"
    terrain.write_bytes(
        b"ATLAS3D1" + struct.pack("<II", 3, 3) + b"\0" * 24
        + b"\0" * (3 * 24) + struct.pack("<III", 0, 1, 2)
    )
    (folder / "mesh3d/index.json").write_text(json.dumps({
        "version": 1, "vertices": 3, "triangles": 1,
        "detail_metres": detail, "tiles": [],
    }))
    return terrain


class PaletteFingerprint(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()


    def test_palette_fingerprint_cross_language_fixture(self):
        # Same fixture and hash as the Rust test: exotic floats,
        # unicode, nested values, null and large integers must
        # canonicalise identically in both languages.
        materials = [
            {
                "type": 7,
                "main": "café-🧪.png",
                "color": [1e-07, 1.0, -0.0, 0.30000000000000004, 0.23000000417232513],
                "nested": {"b": None, "a": [True, 123456789012345]},
            },
            {"type": 3, "cap": {"texture": "x.png", "scale": 2.5}},
        ]
        self.assertEqual(
            artifacts.palette_fingerprint(materials),
            "b11224ba827c6cd08add325c9e2ed033ff5f1b782f40417b1bc95251fa69c4dc",
        )
    def test_palette_fingerprint_tracks_png_and_types(self):
        folder = Path(self.tmp.name) / "colours"
        terrain = make_mesh(Path(self.tmp.name) / "meshroot", 4.0)
        make_colours(Path(self.tmp.name) / "meshroot", terrain)
        colours = Path(self.tmp.name) / "meshroot/terrain-colours"
        first = artifacts.palette_index(colours)
        (colours / "a.png").write_bytes(b"other-png")
        second = artifacts.palette_index(colours)
        self.assertNotEqual(
            first["palette_fingerprint"], second["palette_fingerprint"]
        )
        self.assertEqual(first["material_type_ids"], [1])
        self.assertEqual(
            artifacts.material_type_ids(
                [{"type": 3}, {"type": 1}, {"type": 3}, {}]
            ),
            [1, 3],
        )

    def test_mesh_ready_and_describe_paths(self):
        mesh = self.root / "mesh"
        make_mesh(mesh)
        self.assertTrue(artifacts.mesh_ready(mesh))
        doc = artifacts.describe(mesh, "mesh", "full-1m", fingerprint="fp")
        self.assertEqual(doc["vertex_count"], 3)
        self.assertEqual(
            doc["mesh_signature"],
            artifacts.geometry_signature(mesh / "mesh3d/terrain.bin"),
        )

    def test_describe_grids_and_palette_paths(self):
        grids = self.root / "grids"
        grids.mkdir()
        for index in range(10):
            (grids / f"file-{index}.bin").write_bytes(b"x" * (index + 1))
        doc = artifacts.describe(grids, "grids", "full-1m", fingerprint="fp")
        self.assertEqual(len(doc["files"]), 10)
        self.assertEqual(doc["grid_id"], "full-1m")

        palette = self.root / "palette"
        palette.mkdir()
        (palette / "a.png").write_bytes(b"png")
        (palette / "index.json").write_text(json.dumps({
            "materials": [{"type": 1, "main": "a.png", "color": [0.1]}]
        }))
        doc = artifacts.describe(palette, "palette", fingerprint="fp")
        self.assertEqual(doc["material_type_ids"], [1])
        self.assertTrue(doc["palette_fingerprint"])


class ArtifactValidationTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def test_artifact_ids_fail_closed(self):
        for entry in (
            {"kind": "mesh", "id": "../../escape"},
            {"kind": "grids", "id": "full-quarter"},
            {"kind": "palette", "id": "full-1m"},
            {"kind": "mesh-depth", "id": "full-1m"},
            {"kind": "mesh-depth", "id": "full-1m", "grid_id": "none"},
            {"kind": "mesh", "id": "mini2-1m"},
        ):
            with self.subTest(entry=entry):
                with self.assertRaises(ValueError):
                    artifacts.validate_artifact_entry(
                        entry,
                        "below-zero" if entry["id"] == "mini2-1m" else "subnautica",
                    )

    def test_describe_and_validate_mesh_depth_hashes(self):
        folder = self.root / "depth"
        folder.mkdir()
        (folder / "strip-0.bin").write_bytes(b"strip")
        (folder / "manifest.json").write_text(json.dumps({
            "version": 1, "resolution": 16, "strip_rows": 16,
            "strips": [{"file": "strip-0.bin", "rows": 16, "bytes": 5}],
            "compressed_bytes": 5, "mesh_signature": "abc",
        }))
        with self.assertRaisesRegex(ValueError, "mesh_terrain_sha256"):
            artifacts.describe(
                folder, "mesh-depth", "full-1m", "full-1m",
                fingerprint="fp", game_id="subnautica",
            )
        doc = artifacts.describe(
            folder, "mesh-depth", "full-1m", "full-1m",
            fingerprint="fp", game_id="subnautica",
            extra={
                "mesh_terrain_sha256": "a" * 64,
                "grid_depth_sha256": "b" * 64,
            },
        )
        # The generator-domain signature is preserved verbatim,
        # never replaced by a terrain.bin-only signature.
        self.assertEqual(doc["mesh_signature"], "abc")
        self.assertEqual(doc["mesh_terrain_sha256"], "a" * 64)
        self.assertEqual(doc["grid_depth_sha256"], "b" * 64)
        artifacts.validate_artifact_manifest(
            folder, "mesh-depth", "full-1m", "full-1m",
            game_id="subnautica", fingerprint="fp",
        )
        with self.assertRaisesRegex(ValueError, "identity"):
            artifacts.validate_artifact_manifest(
                folder, "mesh-depth", "full-1m", "full-1m",
                game_id="below-zero", fingerprint="fp",
            )

    def test_empty_staging_is_rejected(self):
        folder = self.root / "empty"
        folder.mkdir()
        with self.assertRaisesRegex(ValueError, "empty"):
            artifacts.describe(
                folder, "mesh", "full-1m", fingerprint="fp",
                game_id="subnautica",
            )


class ArtifactManifestMetadataTests(unittest.TestCase):
    def test_os_metadata_ignored_and_added_file_named(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "mesh"
            make_mesh(folder)
            (folder / "mesh3d" / "tile-0.bin").write_bytes(b"tile")
            index_path = folder / "mesh3d" / "index.json"
            index = json.loads(index_path.read_text())
            index["tiles"] = [{"file": "tile-0.bin"}]
            index_path.write_text(json.dumps(index))
            (folder / ".DS_Store").write_bytes(b"metadata")
            artifacts.describe(
                folder, "mesh", "full-1m", fingerprint="fp",
                game_id="subnautica",
            )
            (folder / "mesh3d" / "Thumbs.db").write_bytes(b"metadata")
            artifacts.validate_artifact_manifest(
                folder, "mesh", "full-1m",
                game_id="subnautica", fingerprint="fp",
            )
            (folder / "mesh3d" / "extra.bin").write_bytes(b"extra")
            with self.assertRaisesRegex(
                ValueError, r"added mesh3d/extra\.bin"
            ):
                artifacts.validate_artifact_manifest(
                    folder, "mesh", "full-1m",
                    game_id="subnautica", fingerprint="fp",
                )
