import json, sys, tempfile, unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
import map_profiles as profiles
from game_profile import profile_for_id


class Profiles(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "data"
        self.root.mkdir()
        (self.root / "objects.bin").write_bytes(b"core")

    def make(self, key):
        folder = self.root / "map-imports" / key
        (folder / "mesh3d").mkdir(parents=True)
        (folder / "mesh3d/index.json").write_text("{}")
        (folder / "mesh3d/terrain.bin").write_bytes(key.encode())
        (folder / "terrain-colours").mkdir()
        (folder / "terrain-colours/index.json").write_text("{}")
        profiles.describe(folder, profiles.BY_ID[key])
        return folder

    def test_catalog(self):
        self.assertEqual(len(profiles.OPTIONS), 9)
        self.assertEqual(profiles.BY_ID["full-third"]["detail_denominator"], 3)
        self.assertEqual(profiles.BY_ID["mini2-1m"]["raster_resolution"], 4096)

    def test_all_excludes_mini2_for_below_zero(self):
        ids = [o["id"] for o in profiles.selected("all", "below-zero")]
        self.assertTrue(ids)
        self.assertTrue(all(i.startswith("full-") for i in ids))
        self.assertEqual(len(profiles.selected("all", "subnautica")), 9)

    def test_coexist_and_delete(self):
        a = self.make("mini2-4m")
        b = self.make("full-half")
        profiles.delete(self.root, "mini2-4m", "textures")
        self.assertTrue((a / "mesh3d").exists())
        self.assertFalse((a / "terrain-colours").exists())
        self.assertTrue((b / "terrain-colours").exists())
        profiles.delete(self.root, "mini2-4m", "mesh")
        self.assertFalse(a.exists())
        self.assertTrue(b.exists())
        self.assertEqual((self.root / "objects.bin").read_bytes(), b"core")

    def test_mesh_depth_classified_and_preserved_without_mesh_rebuild(self):
        folder = self.make("full-1m")
        sidecar = folder / "mesh-depth"
        sidecar.mkdir()
        (sidecar / "manifest.json").write_text(json.dumps({"resolution": 8192}))
        (sidecar / "heights-000.bin.z").write_bytes(b"sidecar-bytes")
        doc = profiles.describe(folder, profiles.BY_ID["full-1m"])
        self.assertTrue(doc["mesh_depth_ready"])
        self.assertEqual(doc["mesh_depth_resolution"], 8192)
        self.assertGreater(doc["mesh_depth_bytes"], 0)
        self.assertEqual(
            doc["bytes"],
            doc["mesh_bytes"] + doc["textures_bytes"] + doc["mesh_depth_bytes"],
        )
        # Deleting textures preserves the sidecar; deleting the
        # mesh removes the whole profile including it.
        profiles.delete(self.root, "full-1m", "textures")
        self.assertTrue((folder / "mesh-depth/manifest.json").exists())
        doc = json.loads((folder / "profile.json").read_text())
        self.assertTrue(doc["mesh_depth_ready"])
        profiles.delete(self.root, "full-1m", "mesh")
        self.assertFalse(folder.exists())

    def test_delete_all(self):
        self.make("mini2-4m")
        self.make("full-half")
        profiles.delete(self.root, "all")
        self.assertEqual(sum(s["mesh_ready"] for s in profiles.status(self.root)), 0)
        self.assertTrue((self.root / "objects.bin").exists())

    def test_failed_activation_restores(self):
        target = self.make("mini2-4m")
        stage = self.root / "stage"
        stage.mkdir()
        original = Path.replace

        def replace(path, dest):
            if path == stage:
                raise OSError("activation failed")
            return original(path, dest)

        with patch.object(Path, "replace", replace):
            with self.assertRaises(OSError):
                profiles.activate(stage, target)
        self.assertEqual((target / "mesh3d/terrain.bin").read_bytes(), b"mini2-4m")

    def test_status_rejects_ready_claim_without_files(self):
        folder = self.make("mini2-4m")
        (folder / "mesh3d/terrain.bin").unlink()
        (folder / "terrain-colours/index.json").write_bytes(b"")
        status = next(
            item for item in profiles.status(self.root) if item["id"] == "mini2-4m"
        )
        self.assertFalse(status["mesh_ready"])
        self.assertFalse(status["textures_ready"])

    def test_status_does_not_walk(self):
        self.make("mini2-4m")
        with patch.object(Path, "rglob", side_effect=AssertionError("unexpected walk")):
            self.assertTrue(profiles.status(self.root)[1]["mesh_ready"])

    def fake_importer(self):
        from types import SimpleNamespace

        work = Path(self.tmp.name) / "work"
        (work / "build/data").mkdir(parents=True)
        (work / "source-fingerprint.json").write_text("{}")
        for name in profiles.SEED:
            (self.root / name).write_text("{}" if name.endswith(".json") else "seed")
        calls = []

        def rasterize():
            calls.append(
                (
                    worker.args.terrain_source,
                    worker.args.mesh_detail,
                    worker.args.terrain_resolution,
                )
            )
            folder = worker.build / "data/mesh3d"
            folder.mkdir()
            (folder / "index.json").write_text("{}")
            (folder / "terrain.bin").write_bytes(str(calls[-1]).encode())
            for name in profiles.MAP_FILES:
                target = worker.build / "data" / name
                if not target.exists():
                    target.write_bytes(b"terrain")

        worker = SimpleNamespace(
            profile=profile_for_id("subnautica"),
            output=self.root,
            scratch=work,
            build=work / "build",
            args=SimpleNamespace(),
            finalising=lambda *args: None,
            check_cancel=lambda: None,
            rasterize=rasterize,
        )
        return worker, calls

    def test_import_all_and_skip_existing(self):
        worker, calls = self.fake_importer()
        with patch("import_game.validate_view_mesh"), patch("import_game.emit"):
            profiles.execute(worker, "all", "mesh")
            profiles.execute(worker, "all", "mesh")
        self.assertEqual(len(calls), 9)
        self.assertEqual(len(set(calls)), 9)
        self.assertEqual(sum(x["mesh_ready"] for x in profiles.status(self.root)), 9)

    def test_materials_overlap_terrain_and_sampling_waits(self):
        import threading
        from import_game import Importer

        worker, calls = self.fake_importer()
        barrier = threading.Barrier(2)
        seen = []
        rasterize = worker.rasterize

        def terrain():
            rasterize()
            barrier.wait(timeout=30)
            seen.append("terrain")

        def materials():
            barrier.wait(timeout=30)
            seen.append("materials")
            folder = worker.build / "data/terrain-colours"
            folder.mkdir(parents=True, exist_ok=True)
            (folder / "index.json").write_text("{}")

        worker.rasterize = terrain
        worker.terrain_colour_materials = materials
        worker._abort_stack = lambda: Importer._abort_stack(worker)
        worker._set_abort_stack = lambda stack: Importer._set_abort_stack(
            worker, stack
        )
        worker.user_cancelled = lambda: False
        worker.parallel_stages = lambda stages: Importer.parallel_stages(
            worker, stages
        )
        worker.terrain_colours = lambda data, materials_ready=False: seen.append(
            ("colours", materials_ready)
        )
        with patch("import_game.validate_view_mesh"), patch(
            "import_game.validate_terrain_colours"
        ), patch("import_game.emit"):
            profiles.execute(worker, "mini2-4m", "all")
        self.assertEqual(len(calls), 1)
        self.assertEqual(seen[-1], ("colours", True))
        self.assertEqual(set(seen[:2]), {"terrain", "materials"})

    def test_cancel_before_activation_preserves_previous(self):
        from import_game import ImportCancelled

        worker, calls = self.fake_importer()
        target = self.make("mini2-4m")
        old = (target / "mesh3d/terrain.bin").read_bytes()
        count = [0]

        def cancel():
            count[0] += 1
            if count[0] == 2:
                raise ImportCancelled("cancelled")

        worker.check_cancel = cancel
        with patch("import_game.validate_view_mesh"), patch("import_game.emit"):
            with self.assertRaises(ImportCancelled):
                profiles.execute(worker, "mini2-4m", "mesh", "reimport")
        self.assertEqual((target / "mesh3d/terrain.bin").read_bytes(), old)

    def test_tile_compression(self):
        import zlib

        folder = self.root / "mesh3d"
        folder.mkdir()
        (folder / "tile.bin").write_bytes(b"example")
        (folder / "index.json").write_text(
            json.dumps({"tiles": [{"file": "tile.bin"}]})
        )
        profiles.compress_tiles(folder)
        self.assertEqual(
            zlib.decompress((folder / "tile.bin.z").read_bytes()), b"example"
        )
        self.assertFalse((folder / "tile.bin").exists())


if __name__ == "__main__":
    unittest.main()
