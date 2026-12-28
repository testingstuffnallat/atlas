"""Both terrain sources reach their own extractor while sharing downstream cave processing."""

from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from import_game import (
    Importer,
    material_sampling_summary,
    terrain_worker_default,
    validate_view_mesh,
)


class TerrainSourceTests(unittest.TestCase):
    def test_default_workers_leave_cores_for_consumers(self):
        # Mirrors tools/extract_full_terrain.py default_workers.
        expected = {1: 1, 2: 1, 3: 1, 4: 2, 6: 4, 8: 6, 10: 8, 12: 8, 32: 8}
        for cpu, workers in expected.items():
            self.assertEqual(terrain_worker_default(cpu), workers)

    def test_material_sampling_summary_totals_tiles_and_stages(self):
        summary = material_sampling_summary(
            {
                "vertex_count": 100,
                "unmapped_vertices": 2,
                "probe_stages": {"0": 90, "1": 10},
            },
            [
                {
                    "vertex_count": 50,
                    "unmapped_vertices": 1,
                    "probe_stages": {"0": 40, "33": 10},
                }
            ],
        )
        self.assertEqual(
            summary,
            "Terrain material sampling: 150 vertices in 1 tiles, "
            "3 unmapped, probe stages 0:130 1:10 33:10",
        )

    def instance(self, root, source):
        obj = Importer.__new__(Importer)
        helper = root / "TerrainProbe.dll"
        helper.touch()
        obj.args = SimpleNamespace(
            terrain_source=source,
            terrain_resolution=2048,
            terrain_probe=helper,
            dotnet="dotnet",
        )
        obj.game = root / "game"
        obj.build = root / "build"
        obj.env = {}
        obj.rasterizers = {"build_small_caves": Path("small-caves")}
        (obj.build / "data").mkdir(parents=True)
        (obj.build / "work").mkdir()
        (obj.build / "data/cave-batches.json").write_text("[]")
        obj.resize_world = Mock()
        obj.tool = Mock()
        obj.run = Mock()
        obj.compile = Mock(side_effect=lambda name: Path(name))
        obj.bundle = Mock(return_value=Path("world.bundle"))

        def asset(_, folder, *args):
            folder.mkdir()
            (folder / "Chunk-0-0-0.obj").touch()

        obj.asset = Mock(side_effect=asset)
        return obj


    def test_3d_geometry_validation_rejects_invalid_index_references(self):
        import struct

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            data = (
                b"ATLAS3D1"
                + struct.pack("<II", 1, 3)
                + struct.pack("<6f", 0, 0, 0, 0, 0, 0)
                + struct.pack("<6f", 0, 0, 0, 0, 1, 0)
                + struct.pack("<3I", 0, 0, 1)
            )
            (root / "terrain.bin").write_bytes(data)
            (root / "index.json").write_text('{"version":1,"vertices":1,"triangles":1}')
            with self.assertRaisesRegex(ValueError, "geometry"):
                validate_view_mesh(root)
            (root / "terrain.bin").write_bytes(data[:-4] + struct.pack("<I", 0))
            self.assertEqual(validate_view_mesh(root), {"vertices": 1, "triangles": 1})
