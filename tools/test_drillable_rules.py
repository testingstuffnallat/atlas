import tempfile
import unittest
from pathlib import Path
from drillable_rules import drillable_fields


class DrillableRulesTests(unittest.TestCase):
    def test_serialized_chance_and_upper_exclusive_rolls(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "assets.xml").write_text(
                "<Assets>"
                + "<Asset><Type>MeshRenderer</Type></Asset>" * 6
                + "<Asset><Type>MonoScript</Type></Asset></Assets>"
            )
            text = "SInt32 techType = 7\n\tfloat chance = 1\nSInt32 minResourcesToSpawn = 1\nSInt32 maxResourcesToSpawn = 3\n"
            fields, raw = drillable_fields(text, root, lambda t: "TestCrystal")
            self.assertEqual(fields["Whole deposit yield"], "6–12")
            self.assertEqual(fields["Acquisition method"], "Drilling")
            self.assertEqual(raw["resources"], [("7", "1")])
            fields, _ = drillable_fields(
                text.replace("chance = 1", "chance = 0.35"),
                root,
                lambda t: "TestCrystal",
            )
            self.assertNotIn("Whole deposit yield", fields)
            self.assertEqual(fields["Deposit chance parameters"], "TestCrystal: 0.35")
            # 6 pieces * mean 1.5 rolls * 0.35 success = 3.15 expected.
            self.assertEqual(fields["Deposit expected yield"], "TestCrystal: 3.15")

    def test_multi_resource_health_and_duplicate_entries(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "assets.xml").write_text(
                "<Assets>"
                + "<Asset><Type>MeshRenderer</Type></Asset>" * 10
                + "</Assets>"
            )
            text = (
                "float health = 200\n"
                "SInt32 techType = 7\n\tfloat chance = 0.5\n"
                "SInt32 techType = 8\n\tfloat chance = 0.5\n"
                "SInt32 techType = 7\n\tfloat chance = 1\n"
                "SInt32 minResourcesToSpawn = 1\n"
                "SInt32 maxResourcesToSpawn = 3\n"
            )
            names = {"7": "Kyanite", "8": "Nickel ore"}
            fields, raw = drillable_fields(text, root, names.__getitem__)
            self.assertEqual(fields["Health per drillable piece"], "200")
            self.assertEqual(fields["Deposit chunks"], "10")
            # Mean rolls 1.5, 10 pieces: Kyanite (0.5 + 0.25) * 15,
            # Nickel ore 0.25 * 15; remainder zero, so range is whole.
            self.assertEqual(
                fields["Deposit expected yield"], "Kyanite: 11.25; Nickel ore: 3.75"
            )
            self.assertEqual(fields["Whole deposit yield"], "10–20")
            self.assertEqual(raw["health"], 200.0)


if __name__ == "__main__":
    unittest.main()
