"""Reuse only complete, matching results; cached files never share writable inodes."""

import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from game_profile import profile_for_id
from terrain_cache import TerrainCache
import data_sections


class TerrainCacheTests(unittest.TestCase):
    def fixture(self, root):
        data = root / "build/data"
        data.mkdir(parents=True)
        tools = root / "build/tools"
        tools.mkdir()
        (tools / "build_view_mesh.cpp").write_text("processor v1")
        (data / "metadata.json").write_text(
            json.dumps(dict(origin=[-2048, -3040, -2048], world_size=4096))
        )
        (root / "source.bundle").write_bytes(b"game fixture")
        (root / "exporter.dll").write_bytes(b"exporter")
        return SimpleNamespace(
            profile=profile_for_id("subnautica"),
            build=root / "build",
            bundles=root,
            args=SimpleNamespace(
                terrain_source="mini2", assetstudio=root / "exporter.dll"
            ),
            bundle=lambda _: root / "source.bundle",
        )

    def output(self, cache):
        for name in cache.required:
            path = cache.output / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(name.encode())

    def test_game_identity_separates_cache_keys(self):
        with tempfile.TemporaryDirectory() as folder:
            obj = self.fixture(Path(folder))
            sn = TerrainCache(obj, True, 2048).key
            obj.profile = profile_for_id("below-zero")
            self.assertNotEqual(TerrainCache(obj, True, 2048).key, sn)

    def test_restore_is_exact_and_uses_independent_files(self):
        with tempfile.TemporaryDirectory() as folder:
            obj = self.fixture(Path(folder))
            cache = TerrainCache(obj, True, 2048)
            self.output(cache)
            cache.store()
            target = cache.output / "mesh3d/terrain.bin"
            expected = target.read_bytes()
            target.write_bytes(b"changed")
            self.assertTrue(cache.restore())
            self.assertEqual(target.read_bytes(), expected)
            target.write_bytes(b"later import")
            self.assertEqual(
                (cache.entry / "mesh3d/terrain.bin").read_bytes(), expected
            )

    def test_restore_removes_stale_tiles_beside_restored_index(self):
        with tempfile.TemporaryDirectory() as folder:
            obj = self.fixture(Path(folder))
            cache = TerrainCache(obj, True, 2048)
            self.output(cache)
            cache.store()
            stale = cache.output / "mesh3d/tiles/stale.bin.z"
            stale.parent.mkdir(parents=True)
            stale.write_bytes(b"partial tile from an interrupted import")
            self.assertTrue(cache.restore())
            self.assertFalse(stale.exists())

    def test_corruption_and_source_changes_invalidate(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            obj = self.fixture(root)
            cache = TerrainCache(obj, True, 2048)
            self.output(cache)
            cache.store()
            (cache.entry / "mesh3d/terrain.bin").write_bytes(b"corrupt")
            self.assertFalse(cache.restore())
            (root / "source.bundle").write_bytes(b"updated game")
            self.assertNotEqual(TerrainCache(obj, True, 2048).key, cache.key)
            (root / "build/tools/build_view_mesh.cpp").write_text("processor v2")
            self.assertNotEqual(TerrainCache(obj, True, 2048).key, cache.key)

    def test_optional_cache_failure_preserves_generated_output(self):
        from unittest.mock import patch

        with tempfile.TemporaryDirectory() as folder:
            obj = self.fixture(Path(folder))
            cache = TerrainCache(obj, True, 2048)
            self.output(cache)
            before = (cache.output / "mesh3d/terrain.bin").read_bytes()
            with patch(
                "terrain_cache.shutil.copy2", side_effect=OSError("cache unavailable")
            ):
                self.assertFalse(cache.store())
            self.assertEqual((cache.output / "mesh3d/terrain.bin").read_bytes(), before)
            self.assertFalse(cache.entry.exists())

    def test_quality_and_slot_labels_invalidate_map_cache(self):
        with tempfile.TemporaryDirectory() as folder:
            obj = self.fixture(Path(folder))
            data = obj.build / "data"
            (data / "slots.bin").write_bytes(b"slots")
            (data / "cave-batches.json").write_text("[]")
            first = TerrainCache(obj, False, 2048)
            self.assertNotEqual(first.key, TerrainCache(obj, False, 4096).key)
            meta = json.loads((data / "metadata.json").read_text())
            meta["slot_biomes"] = {"1": "safeshallows_cave"}
            (data / "metadata.json").write_text(json.dumps(meta))
            self.assertNotEqual(first.key, TerrainCache(obj, False, 2048).key)
            self.assertEqual(
                TerrainCache(obj, True, 1024).key, TerrainCache(obj, True, 4096).key
            )

    def test_snapshot_metadata_keys_cache_like_live_metadata(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            obj = self.fixture(root)
            live_key = TerrainCache(obj, True, 2048).key
            snapshot = root / "terrain-metadata.json"
            snapshot.write_text(
                json.dumps(dict(origin=[0, 0, 0], world_size=4096))
            )
            snapshot_key = TerrainCache(
                obj, True, 2048, metadata=snapshot
            ).key
            self.assertNotEqual(snapshot_key, live_key)
            # Same content in the live file keys identically: overlapping
            # terrain does not invalidate previously cached results.
            (obj.build / "data/metadata.json").write_text(snapshot.read_text())
            self.assertEqual(TerrainCache(obj, True, 2048).key, snapshot_key)

    def test_cleanup_keeps_terrain_cache_without_encyclopedia(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            obj = self.fixture(root)
            cache = TerrainCache(obj, True, 2048)
            self.output(cache)
            cache.store()
            (obj.build / "work/throwaway").mkdir()
            data_sections.cleanup_import_work(root, obj.build)
            self.assertTrue((cache.entry / "cache.json").is_file())
            self.assertFalse((obj.build / "work/throwaway").exists())

    def test_mesh_detail_and_tiling_invalidate_and_tiles_are_cached(self):
        with tempfile.TemporaryDirectory() as folder:
            obj = self.fixture(Path(folder))
            base = TerrainCache(obj, True, 2048)
            obj.args.mesh_detail = 0.5
            obj.args.tiled_mesh = True
            half = TerrainCache(obj, True, 2048)
            self.assertNotEqual(base.key, half.key)
            obj.args.mesh_detail = 0.25
            self.assertNotEqual(half.key, TerrainCache(obj, True, 2048).key)
            self.output(half)
            tile = half.output / "mesh3d/tiles/test.bin.z"
            tile.parent.mkdir()
            tile.write_bytes(b"compressed fixture")
            half.store()
            tile.unlink()
            self.assertTrue(half.restore())
            self.assertEqual(tile.read_bytes(), b"compressed fixture")
