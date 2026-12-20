"""The selected terrain world supplies coordinates and semantic cave names."""

import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from game_profile import profile_for_id
from game_world import world_dir, origin, bz_small_group
from extract_world_origin import extract


class WorldTests(unittest.TestCase):
    def test_below_zero_uses_expansion_and_requires_verified_origin(self):
        with tempfile.TemporaryDirectory() as temporary:
            game = Path(temporary)
            world = game / "StreamingAssets/SNUnmanagedData/Expansion"
            world.mkdir(parents=True)
            (world / "biomeMap.bin").touch()
            self.assertEqual(world_dir(game), world)
            with patch.dict("os.environ", {}, clear=True):
                with self.assertRaisesRegex(ValueError, "terrain transform"):
                    origin(game)
            profile = game / "world.json"
            profile.write_text(
                json.dumps({"origin": [-2048, -3040, -2048]}), encoding="utf-8"
            )
            with patch.dict("os.environ", {"ATLAS_WORLD_PROFILE": str(profile)}):
                self.assertEqual(origin(game), [-2048, -3040, -2048])

    def test_authored_tags_map_to_their_own_game_layers(self):
        for tag, layer in [
            ("twistyBridges_Deep", 2),
            ("PurpleVents_Deep", 2),
            ("MethaneIceCave", 2),
            ("lilyPads_Deep", 3),
            ("CrystalCave_Inner", 4),
            ("fabricatorcaverns", 5),
        ]:
            self.assertEqual(profile_for_id("below-zero").major_layer(tag), layer)
        self.assertIsNone(profile_for_id("below-zero").major_layer("LostRiver"))
        self.assertEqual(profile_for_id("subnautica").major_layer("LostRiver"), 3)
        self.assertIsNone(profile_for_id("subnautica").major_layer("CrystalCave"))
        self.assertEqual(bz_small_group("ArcticKelp_CaveInner_Open"), 1)
        self.assertEqual(bz_small_group("ArcticSpires_SpyPenguinCave"), 8)

    def test_scene_origin_rejects_unresolved_and_rotated_parents(self):
        transform = {
            "kind": "Transform",
            "game_object": {"file": 0, "path": "1"},
            "position": [-2048, -3040, -2048],
            "rotation": [0, 0, 0, 1],
            "scale": [1, 1, 1],
            "parent": {"file": 0, "path": "0"},
        }
        scene = {
            "scene": {
                "objects": {
                    "1": {"kind": "GameObject", "name": "Voxeland"},
                    "2": transform,
                }
            }
        }
        self.assertEqual(extract(scene)["origin"], [-2048, -3040, -2048])
        transform["parent"] = {"file": 1, "path": "3"}
        with self.assertRaisesRegex(ValueError, "parent"):
            extract(scene)
        transform["parent"] = {"file": 0, "path": "0"}
        transform["rotation"] = [0, 1, 0, 0]
        with self.assertRaisesRegex(ValueError, "Rotated"):
            extract(scene)
