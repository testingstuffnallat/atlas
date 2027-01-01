"""Synthetic source/prefab fixtures; no actual game content is distributed."""

from pathlib import Path
import tempfile
import unittest
from base_planner_rules import apply_rules, numeric, depth_curve, validate_rules


class BaseRuleExtractionTests(unittest.TestCase):
    def test_numeric_constant_grammar_rejects_code(self):
        self.assertEqual(numeric("9f / 3f * -2f"), -6)
        with self.assertRaises(ValueError):
            numeric('__import__("os").system("echo invalid")')

    def test_prefab_values_override_class_initializers_and_unknown_caps_stay_null(self):
        with tempfile.TemporaryDirectory() as d:
            evidence = Path(d)
            (evidence / "BaseHullStrength.cs").write_text(
                "private const float InitialStrength = 6f;"
            )
            (evidence / "SolarPanel.cs").write_text(
                "public float maxDepth = 999f; float amount = GetRechargeScalar() * DayNightCycle.main.deltaTime * 2f * 3f;"
            )
            (evidence / "BaseBioReactor.cs").write_text(
                "private const float powerPerSecond = 9f / 3f;"
                " _container = new ItemsContainer(4, 4, root, label, null);"
            )
            (evidence / "BaseNuclearReactor.cs").write_text(
                'private static string[] slotIDs = new string[4] { "A", "B", "C", "D" };'
            )
            base = """enum CellType : byte { Empty, Room, Foundation } enum FaceType : byte { None, Window }
            float[] CellHullStrength = new float[3] {0f, -2f, 3f};
            float[] FaceHullStrength = new float[2] {0f, -3f};
            float x = Mathf.Max(1f, 1f + (num - 10f) / 20f) * str;"""
            prefabs = {
                "SolarPanel": {
                    "scalars": {
                        "SolarPanel": {"maxDepth": 123},
                        "PowerSource": {"maxPower": 8},
                    }
                },
                "BatteryCharger": {
                    "scalars": {"BatteryCharger": {"chargeSpeed": 0.25}},
                    "documents": {
                        "BatteryCharger": [
                            "List`1 slotDefinitions\n\tArray Array\n\tint size = 3"
                        ]
                    },
                },
                "Battery": {"scalars": {"Battery": {"_capacity": 8}}},
            }
            pieces = [
                {"tech": "Room", "cell_type": "Room", "glass": True},
                {"tech": "Window", "face_type": 1},
                {"tech": "GlassFoundation", "cell_type": "Foundation", "glass": True},
                {"tech": "SolarPanel"},
            ]
            rules = apply_rules(pieces, base, prefabs, evidence)
            self.assertEqual(pieces[0]["integrity"], -4)
            self.assertEqual(pieces[1]["integrity"], -3)
            self.assertEqual(pieces[2]["integrity"], 0)
            self.assertEqual(rules["energy"]["solar"]["rate"], 6)
            self.assertEqual(rules["energy"]["solar"]["max_depth"], 123)
            self.assertIsNone(rules["energy"]["bioreactor"]["capacity"])
            self.assertEqual(rules["energy"]["chargers"]["BatteryCharger"]["slots"], 3)
            self.assertEqual(rules["integrity"]["depth_start_m"], 10)
            self.assertEqual(rules["integrity"]["depth_scale_m"], 20)
            rules = apply_rules(
                [],
                base,
                prefabs,
                evidence,
                built_components={
                    "BaseBioReactor": {
                        "PowerSource": {"maxPower": 12},
                        "StorageContainer": {"width": 4, "height": 4},
                    }
                },
            )
            self.assertEqual(rules["energy"]["bioreactor"]["capacity"], 12)
            self.assertEqual(rules["energy"]["bioreactor"]["storage_width"], 4)
            self.assertEqual(rules["energy"]["bioreactor"]["storage_height"], 4)
            self.assertIsNone(rules["energy"]["nuclear"]["storage_width"])
            self.assertEqual(rules["energy"]["nuclear"]["equipment_slots"], 4)

    def test_below_zero_docking_uses_dockable_and_room_loads_are_code_gated(self):
        with tempfile.TemporaryDirectory() as d:
            evidence = Path(d)
            (evidence / "BaseControlRoom.cs").write_text(
                "baseComp.SetPowered(cell, powered);"
            )
            (evidence / "Dockable.cs").write_text(
                "private const float maxRechargeFraction = 0.03f;"
            )
            (evidence / "Vehicle.cs").write_text("private const float unrelated = 1f;")
            (evidence / "Charger.cs").write_text(
                "if (powerConsumer.IsPowered()) { ConsumePower(); }"
            )
            source = """enum CellType : byte { Empty, Room } enum FaceType : byte { None, Window }
            float[] CellHullStrength = new float[2] {0f, -2f};
            float[] FaceHullStrength = new float[2] {0f, -3f};
            void SetPowered() {}"""
            pieces = [{"tech": "BatteryCharger"}, {"tech": "SolarPanel"}]
            rules = apply_rules(pieces, source, {}, evidence)
            self.assertTrue(rules["energy"]["room_power_control"])
            self.assertEqual(rules["energy"]["moonpool"]["rate_fraction"], 0.03)
            self.assertIsNone(rules["energy"]["moonpool"]["standard_vehicle_capacity"])
            self.assertTrue(pieces[0]["power"]["room_power_controlled"])
            self.assertFalse(pieces[1]["power"]["room_power_controlled"])

    def test_standard_vehicle_capacity_comes_from_dockable_prefabs(self):
        with tempfile.TemporaryDirectory() as d:
            evidence = Path(d)
            (evidence / "BaseRechargePlatform.cs").write_text(
                "float amount = Mathf.Min(capacity - charge, capacity * 0.02f);"
            )
            base = """enum CellType : byte { Empty, Room } enum FaceType : byte { None, Window }
            float[] CellHullStrength = new float[2] {0f, -2f};
            float[] FaceHullStrength = new float[2] {0f, -3f};
            void SetPowered() {}"""
            prefabs = {
                "Vehicle": {
                    "scalars": {
                        "EnergyMixin": {"defaultBattery": 43},
                        "Dockable": {},
                        "TechTag": {"type": 100},
                    }
                },
                "Tool": {
                    "scalars": {
                        "EnergyMixin": {"defaultBattery": 44},
                        "TechTag": {"type": 101},
                    }
                },
                "PowerCell": {
                    "scalars": {"Battery": {"_capacity": 200}, "TechTag": {"type": 43}}
                },
                "Battery": {
                    "scalars": {"Battery": {"_capacity": 100}, "TechTag": {"type": 44}}
                },
            }
            rules = apply_rules([], base, prefabs, evidence)
            self.assertEqual(
                rules["energy"]["moonpool"]["standard_vehicle_capacity"], 200
            )
            self.assertEqual(
                rules["energy"]["recharge_platform"]["standard_vehicle_capacity"], 200
            )
            self.assertEqual(rules["energy"]["recharge_platform"]["rate_fraction"], 0.02)

    def test_empty_rules_fail_instead_of_shipping(self):
        with tempfile.TemporaryDirectory() as d:
            # No Base evidence at all: hull tables cannot be read, so
            # extraction must fail rather than emit empty rules.
            with self.assertRaisesRegex(ValueError, "rules are empty"):
                apply_rules([], "", {}, Path(d))
        for rules in (None, {}, {"schema_version": 1, "integrity": {"cell": {}, "face": {}}, "energy": {}}):
            with self.assertRaisesRegex(ValueError, "rules are empty"):
                validate_rules(rules)

    def test_weighted_curve_is_explicitly_unsupported(self):
        doc = "AnimationCurve depthCurve\n\t\t[0]\n\t\tfloat time = 0\n\t\tfloat value = 0\n\t\tfloat inSlope = 1\n\t\tfloat outSlope = 1\n\t\tint weightedMode = 1"
        with self.assertRaises(ValueError):
            depth_curve([doc])


if __name__ == "__main__":
    unittest.main()
