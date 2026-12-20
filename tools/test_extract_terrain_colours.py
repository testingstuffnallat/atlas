"""Unit tests for terrain material property mapping and repairs."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from extract_terrain_colours import (
    COLOR_PROPERTIES,
    TEXTURE_PROPERTIES,
    clamp_cap_border,
    clamp_sharpness,
    first_present,
    repair_colour,
    usable_scale,
)


class PropertyMappingTests(unittest.TestCase):
    def test_canonical_names_win_over_aliases(self):
        envs = {"_SideTex": "alias", "_SideTexture": "canonical"}
        self.assertEqual(
            first_present(envs, TEXTURE_PROPERTIES["side"]),
            ("_SideTexture", "canonical"),
        )

    def test_alias_used_when_canonical_missing(self):
        envs = {"_TopTexture": "cap"}
        self.assertEqual(
            first_present(envs, TEXTURE_PROPERTIES["cap"]),
            ("_TopTexture", "cap"),
        )
        colours = {"_SideColor": "side", "_Color": "main"}
        self.assertEqual(
            first_present(colours, COLOR_PROPERTIES["side_color"]),
            ("_SideColor", "side"),
        )

    def test_missing_property(self):
        self.assertEqual(first_present({}, TEXTURE_PROPERTIES["main"]), (None, None))


class RepairTests(unittest.TestCase):
    def test_usable_scale_range(self):
        self.assertEqual(usable_scale(0.04, 0.1), 0.04)
        self.assertEqual(usable_scale(-0.02, 0.1), -0.02)
        for degenerate in (None, 0.0, 0.0001, 50.0):
            self.assertEqual(usable_scale(degenerate, 0.1), 0.1)

    def test_authored_sharpness_and_border_survive(self):
        self.assertEqual(clamp_sharpness(67.3), 67.3)
        self.assertEqual(clamp_sharpness(None), 2.0)
        self.assertEqual(clamp_sharpness(-2.0), 0.05)
        self.assertEqual(clamp_cap_border(1.0), 1.0)
        self.assertEqual(clamp_cap_border(None), 0.1)
        self.assertEqual(clamp_cap_border(3.0), 1.0)

    def test_repair_colour(self):
        self.assertEqual(repair_colour([0.0, 0.0, 0.0, 1.0]), [1.0, 1.0, 1.0, 1.0])
        self.assertEqual(
            repair_colour([0.01, 0.02, 0.0, 0.5]), [1.0, 1.0, 1.0, 0.5]
        )
        # Legitimate dark tints survive; negatives clamp.
        self.assertEqual(
            repair_colour([0.2, 0.1, 0.05, 1.0]), [0.2, 0.1, 0.05, 1.0]
        )
        self.assertEqual(repair_colour([-1.0, 0.5, 0.5, 1.0]), [0.0, 0.5, 0.5, 1.0])


if __name__ == "__main__":
    unittest.main()
