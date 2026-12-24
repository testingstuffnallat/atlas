"""Both terrain sources reach their own extractor while sharing downstream cave processing."""

import json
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

    def test_full_source_uses_selected_game_mesher_and_never_exports_mini2(self):
        with tempfile.TemporaryDirectory() as folder:
            obj = self.instance(Path(folder), "full")
            obj.rasterize()
            obj.asset.assert_not_called()
            args = obj.tool.call_args_list[0].args
            self.assertEqual(args[0], "extract_full_terrain.py")
            self.assertIn("--helper", args)
            self.assertIn("--resolution", args)
            self.assertEqual(
                obj.tool.call_args_list[-1].args[0], "build_small_caves.py"
            )

    def test_regeneration_clears_retained_partial_mesh(self):
        # A failed import leaves its partial mesh3d in the retained
        # build tree; regenerating (either source) must start empty or
        # the view builder rejects the first tile key already written.
        with tempfile.TemporaryDirectory() as folder:
            obj = self.instance(Path(folder), "full")
            stale = obj.build / "data/mesh3d/tiles/batch-0-0-0.bin.z"
            stale.parent.mkdir(parents=True)
            stale.write_bytes(b"partial")
            obj.rasterize()
            self.assertFalse((obj.build / "data/mesh3d").exists())

    def test_snapshot_metadata_skips_resize_and_feeds_terrain_readers(self):
        # map_data resizes + snapshots before branching; rasterize must
        # not resize again or read the live metadata the catalog branch
        # is rewriting.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            obj = self.instance(root, "full")
            snapshot = root / "terrain-metadata.json"
            snapshot.write_text("{}")
            obj.rasterize(metadata_snapshot=snapshot)
            obj.resize_world.assert_not_called()
            args = obj.tool.call_args_list[0].args
            self.assertEqual(args[args.index("--metadata") + 1], snapshot)
            self.assertEqual(
                obj.tool.call_args_list[-1].args,
                ("build_small_caves.py", "--metadata", snapshot),
            )

    def test_mini2_source_preserves_asset_export_and_both_rasterizers(self):
        with tempfile.TemporaryDirectory() as folder:
            obj = self.instance(Path(folder), "mini2")
            obj.rasterize()
            obj.asset.assert_called_once()
            self.assertEqual(obj.run.call_count, 3)
            self.assertFalse(
                any(
                    call.args[0] == "extract_full_terrain.py"
                    for call in obj.tool.call_args_list
                )
            )

    def test_3d_only_does_not_resize_or_rebuild_the_2d_map(self):
        with tempfile.TemporaryDirectory() as folder:
            obj = self.instance(Path(folder), "full")
            obj.rasterize(mesh_only=True)
            obj.resize_world.assert_not_called()
            args = obj.tool.call_args.args
            self.assertIn("--view-builder", args)
            self.assertNotIn("--depth-rasterizer", args)
            self.assertNotIn("--cave-rasterizer", args)
            self.assertFalse(
                any(
                    call.args[0] == "build_small_caves.py"
                    for call in obj.tool.call_args_list
                )
            )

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

    def test_missing_full_helper_fails_without_silent_mini2_fallback(self):
        with tempfile.TemporaryDirectory() as folder:
            obj = self.instance(Path(folder), "full")
            obj.args.terrain_probe.unlink()
            with self.assertRaisesRegex(RuntimeError, "requires TerrainProbe"):
                obj.rasterize()
            obj.asset.assert_not_called()
