import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from game_profile import (
    PROFILES,
    legacy_profile,
    profile_for_game_root,
    profile_for_id,
    profile_from_metadata,
)


class GameProfileTests(unittest.TestCase):
    def test_unknown_id_fails_closed(self):
        for bad in ("subnautica-2", "", None, 3):
            with self.assertRaises(ValueError):
                profile_for_id(bad)

    def test_legacy_missing_id_is_original_game_only(self):
        self.assertEqual(legacy_profile(None).id, "subnautica")
        self.assertEqual(legacy_profile("").id, "subnautica")
        self.assertEqual(legacy_profile("below-zero").id, "below-zero")
        with self.assertRaises(ValueError):
            legacy_profile("below-zero-2")
        self.assertEqual(profile_from_metadata({}).id, "subnautica")
        with self.assertRaises(ValueError):
            profile_from_metadata({"game_id": "unknown"})

    def test_capabilities_are_explicit_and_differ(self):
        sn = PROFILES["subnautica"]
        bz = PROFILES["below-zero"]
        self.assertTrue(sn.save_files and sn.map_3d and sn.object_renders)
        self.assertFalse(bz.save_files or bz.map_3d or bz.object_renders)
        self.assertFalse(bz.scanner_terrain)
        self.assertTrue(bz.pointer_reference)
        # Exclusive files are required only by their own game.
        self.assertTrue(sn.requires_file("aurora-shape.json"))
        self.assertFalse(bz.requires_file("aurora-shape.json"))
        self.assertTrue(bz.requires_file("metadata.json"))

    def test_layer_definitions_are_per_game(self):
        sn = PROFILES["subnautica"]
        bz = PROFILES["below-zero"]
        self.assertEqual([layer.name for layer in bz.layers][4], "Crystal Caves")
        self.assertEqual([layer.name for layer in sn.layers][4], "Inactive Lava Zone")
        # Storage ABI is shared; names/tags are not.
        self.assertEqual(
            [layer.storage for layer in sn.layers],
            [layer.storage for layer in bz.layers],
        )
        self.assertEqual(bz.major_layer("CrystalCave_Inner"), 4)
        self.assertIsNone(sn.major_layer("CrystalCave_Inner"))
        self.assertEqual(sn.major_layer("ILZCorridor"), 4)
        self.assertIsNone(bz.major_layer("ILZCorridor"))
        metadata = bz.layers[4].as_metadata()
        self.assertEqual(metadata["name"], "Crystal Caves")
        self.assertEqual(metadata["biome_prefixes"], ["crystalcave"])

    def test_profile_for_game_root(self):
        import tempfile

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            world = root / "StreamingAssets/SNUnmanagedData/Expansion"
            world.mkdir(parents=True)
            (world / "biomeMap.bin").write_bytes(b"x")
            self.assertEqual(profile_for_game_root(root).id, "below-zero")
            other = root / "StreamingAssets/SNUnmanagedData/Build18"
            other.mkdir()
            (other / "biomeMap.bin").write_bytes(b"x")
            with self.assertRaises(ValueError):
                profile_for_game_root(root)


if __name__ == "__main__":
    unittest.main()
