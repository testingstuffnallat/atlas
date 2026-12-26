from test_support import data_file

"""Check authored hazard defaults, transforms and projection semantics offline."""
from pathlib import Path
import json, unittest
from extract_aurora_hazards import radius_after, section_radius

BASE = Path(__file__).resolve().parents[1]


class HazardTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.data = json.loads((data_file("aurora-hazards.json")).read_text())

    def test_radiation_defaults_and_time_changes(self):
        r = self.data["radiation"]
        self.assertEqual(
            (
                r["start_radius"],
                r["max_radius"],
                r["growth_per_second"],
                r["dissipation_per_second"],
            ),
            (675, 950, 0.1, -0.25),
        )
        self.assertEqual(radius_after(675, 2750, True, 950, 0.1, -0.25), 950)
        self.assertEqual(radius_after(950, 3800, False, 950, 0.1, -0.25), 0)
        self.assertEqual(radius_after(675, 99999, True, 950, 0.1, -0.25), 950)

    def test_centers_respect_spawn_transform_not_colliding_ids(self):
        r = self.data["radiation"]["center_xyz"]
        e = self.data["explosion"]["center_xyz"]
        for value, expected in zip(
            r, [1037.9636571953, -3.3553899625, -163.1033280058]
        ):
            self.assertAlmostEqual(value, expected, places=6)
        self.assertEqual(e, [764.388, -70.20728, -138.584])
        self.assertEqual(
            self.data["provenance"]["radiation_transform_chain"][0]["name"],
            "RadiationOffset",
        )
        self.assertEqual(
            self.data["provenance"]["prefab_spawn"]["scene_gameobject_path_id"], 18
        )
        self.assertNotAlmostEqual(r[0], 774.2748)

    def test_damage_and_force_radii_are_distinct(self):
        e = self.data["explosion"]
        self.assertEqual(e["damage_radius"], 500)
        self.assertEqual(e["max_damage"], 2000)
        self.assertEqual(e["force_radius"], 5000)
        self.assertEqual(e["damage_event_seconds_after_countdown"], 25)
        damage = lambda distance: (
            e["max_damage"]
            * max(0, (e["damage_radius"] - distance) / e["damage_radius"])
        )
        self.assertEqual(damage(0), 2000)
        self.assertEqual(damage(250), 1000)
        self.assertEqual(damage(500), 0)

    def test_projection_is_not_depth_specific_damage(self):
        self.assertEqual(section_radius(500, -70, -70), 500)
        self.assertEqual(section_radius(500, -70, -570), 0)
        self.assertLess(section_radius(500, -70, 0), 500)


if __name__ == "__main__":
    unittest.main()
