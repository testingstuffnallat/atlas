"""Independent terrain media cannot silently bind to another imported mesh."""

import hashlib
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from import_game import Importer, validate_terrain_colours, validate_view_mesh


class TerrainColourTests(unittest.TestCase):
    def fixture(self, root):
        (root / "mesh3d").mkdir()
        (root / "terrain-colours").mkdir()
        mesh = b"ATLAS3D1" + struct.pack("<II6f6f3I", 1, 3, *([0.0] * 12), 0, 0, 0)
        (root / "mesh3d/terrain.bin").write_bytes(mesh)
        (root / "terrain-colours/vertex-types.bin").write_bytes(b"\1")
        (root / "terrain-colours/albedo.png").write_bytes(b"png")
        index = dict(
            version=1,
            vertex_count=1,
            index_count=3,
            source_mesh_sha256=hashlib.sha256(mesh).hexdigest(),
            materials=[dict(type=0), dict(type=1, main="albedo.png")],
        )
        (root / "terrain-colours/index.json").write_text(json.dumps(index))
        return index

    def test_rejects_geometry_replacement_even_with_identical_counts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.fixture(root)
            validate_terrain_colours(root)
            mesh = bytearray((root / "mesh3d/terrain.bin").read_bytes())
            struct.pack_into("<f", mesh, 40, 1.0)
            (root / "mesh3d/terrain.bin").write_bytes(mesh)
            with self.assertRaisesRegex(ValueError, "another mesh"):
                validate_terrain_colours(root)

    def test_rejects_all_unavailable_material_data(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.fixture(root)
            (root / "terrain-colours/vertex-types.bin").write_bytes(b"\0")
            with self.assertRaisesRegex(ValueError, "no material data"):
                validate_terrain_colours(root)

    def test_rejects_palette_without_textures(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            doc = self.fixture(root)
            del doc["materials"][1]["main"]
            (root / "terrain-colours/index.json").write_text(json.dumps(doc))
            with self.assertRaisesRegex(ValueError, "no textures"):
                validate_terrain_colours(root)

    def test_texture_path_must_stay_inside_media_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            doc = self.fixture(root)
            doc["materials"][0]["main"] = "../outside.png"
            (root / "terrain-colours/index.json").write_text(json.dumps(doc))
            with self.assertRaisesRegex(ValueError, "texture path"):
                validate_terrain_colours(root)

    def test_materials_ready_sampling_skips_reextraction(self):
        from types import SimpleNamespace

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            helper = root / "TerrainProbe.dll"
            helper.touch()
            imp = object.__new__(Importer)
            imp.build = root / "build"
            (imp.build / "data").mkdir(parents=True)
            (imp.build / "work").mkdir()
            imp.game = root / "game"
            imp.identity = "subnautica"
            imp.completed = 0
            imp.args = SimpleNamespace(
                terrain_probe=helper,
                dotnet="dotnet",
                assetstudio=root / "AssetStudio.dll",
                schema_probe=None,
                tiled_mesh=False,
            )
            tools = []
            output = imp.build / "data/terrain-colours"

            def tool(name, *args):
                tools.append(name)
                output.mkdir(parents=True, exist_ok=True)
                (output / "index.json").write_text('{"version": 1}')

            def run(command, label=None):
                (output / "material-sampling.json").write_text(
                    json.dumps(
                        dict(
                            vertex_count=1,
                            index_count=3,
                            geometry_signature="g",
                            source_mesh_sha256="s",
                        )
                    )
                )

            imp.tool = tool
            imp.run = run
            imp.terrain_colours(imp.build / "data")
            self.assertEqual(tools, ["extract_terrain_colours.py"])
            # Overlapped materials must survive sampling untouched.
            (output / "marker.txt").write_text("keep")
            imp.terrain_colours(imp.build / "data", materials_ready=True)
            self.assertEqual(tools, ["extract_terrain_colours.py"])
            self.assertEqual((output / "marker.txt").read_text(), "keep")
            index = json.loads((output / "index.json").read_text())
            self.assertEqual(index["vertex_count"], 1)

    def tile_fixture(self, root, count=24):
        """Overview plus compressed detail tiles with colour bindings."""
        import zlib

        index = self.fixture(root)
        (root / "mesh3d/tiles").mkdir()
        (root / "terrain-colours/bindings").mkdir()
        (root / "mesh3d/index.json").write_text(
            json.dumps(dict(version=1, vertices=1, triangles=1, tiles=[]))
        )
        tiles, bindings = [], []
        for number in range(count):
            raw = b"ATLAS3D1" + struct.pack(
                "<II6f6f3I", 1, 3, *([float(number)] * 12), 0, 0, 0
            )
            key = f"tile{number:02d}"
            (root / f"mesh3d/tiles/{key}.bin.z").write_bytes(
                zlib.compress(raw, 1)
            )
            tiles.append(
                dict(
                    key=key,
                    file=f"tiles/{key}.bin.z",
                    compression="zlib",
                    vertices=1,
                    indices=3,
                )
            )
            (root / f"terrain-colours/bindings/{key}.bin").write_bytes(b"\0")
            bindings.append(
                dict(
                    key=key,
                    file=f"bindings/{key}.bin",
                    report=dict(
                        vertex_count=1,
                        source_mesh_sha256=hashlib.sha256(raw).hexdigest(),
                    ),
                )
            )
        (root / "mesh3d/index.json").write_text(
            json.dumps(dict(version=1, vertices=1, triangles=1, tiles=tiles))
        )
        (root / "terrain-colours/material-sampling-index.json").write_text(
            json.dumps(dict(tiles=bindings))
        )
        return tiles

    def test_parallel_tile_validation_accepts_valid_tiles(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.tile_fixture(root)
            self.assertEqual(
                validate_view_mesh(root / "mesh3d", workers=4),
                {"vertices": 1, "triangles": 1},
            )
            # Second pass reuses the fused tile facts and still passes.
            validate_terrain_colours(root, workers=4)

    def test_parallel_tile_validation_raises_earliest_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tiles = self.tile_fixture(root)
            # Corrupt an early tile and duplicate a later key: the serial
            # loop raised the corruption first, and so must the pool.
            (root / "mesh3d/tiles/tile02.bin.z").write_bytes(b"not zlib")
            tiles.append(dict(tiles[5]))
            (root / "mesh3d/index.json").write_text(
                json.dumps(dict(version=1, vertices=1, triangles=1, tiles=tiles))
            )
            with self.assertRaises(Exception) as caught:
                validate_view_mesh(root / "mesh3d", workers=4)
            self.assertNotIn("duplicate", str(caught.exception))

    def test_tile_validation_rechecks_mutated_copy(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.tile_fixture(root, count=4)
            validate_terrain_colours(root, workers=2)
            # Replace a tile with different geometry of the same shape;
            # the new inode must not reuse the memoised digest.
            import zlib

            raw = b"ATLAS3D1" + struct.pack(
                "<II6f6f3I", 1, 3, *([99.0] * 12), 0, 0, 0
            )
            replacement = root / "mesh3d/tiles/replacement.bin.z"
            replacement.write_bytes(zlib.compress(raw, 1))
            replacement.replace(root / "mesh3d/tiles/tile01.bin.z")
            with self.assertRaisesRegex(ValueError, "another mesh"):
                validate_terrain_colours(root, workers=2)

    def test_delete_mesh_keeps_palette_and_grid(self):
        # Palette, mapping, mesh and grid are separate artifacts:
        # deleting a mesh cascades to its mapping (which samples
        # that mesh) but keeps the palette and grid for reuse.
        import io
        from contextlib import redirect_stdout

        import orchestrator
        from lib import dataset
        from lib.registry import Registry

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "data"
            root.mkdir()
            dataset.ensure_root_manifest(root, "subnautica", "fp")
            folders = {}
            for parts in (("meshes", "full-1m"), ("mappings", "full-1m"),
                          ("grids", "full-1m"), ("palette",)):
                folder = root / "map-artifacts" / Path(*parts)
                folder.mkdir(parents=True)
                (folder / "artifact.json").write_text("{}")
                folders[parts[0]] = folder
            plan = {
                "game_id": "subnautica",
                "output": str(root),
                "scratch": str(Path(tmp) / "scratch"),
                "artifacts": [{"kind": "mesh", "id": "full-1m"}],
            }
            with redirect_stdout(io.StringIO()):
                orchestrator.run_delete(plan, Registry())
            self.assertFalse(folders["meshes"].exists())
            self.assertFalse(folders["mappings"].exists())
            self.assertTrue(folders["palette"].exists())
            self.assertTrue(folders["grids"].exists())
