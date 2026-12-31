from test_support import data_file

"""Validate extracted game statistics and links without requiring the game."""
from pathlib import Path
import json, unittest

BASE = Path(__file__).resolve().parents[1]


class TechInfoTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.data = json.loads((data_file("tech-info.json")).read_text())
        cls.meta = json.loads((data_file("metadata.json")).read_text())

    def entity(self, tech):
        entity = next(e for e in self.meta["types"] if e["tech"] == tech)
        return self.data["by_entity"][entity["id"]]

    def test_references_and_values(self):
        self.assertTrue(
            set(self.data["by_entity"]).issubset({e["id"] for e in self.meta["types"]})
        )
        for table in ("by_entity", "by_tech"):
            for key, values in self.data[table].items():
                self.assertIsInstance(key, str)
                self.assertTrue(key)
                for prop, value in values.items():
                    self.assertIsInstance(prop, str)
                    if prop in ("item_size", "container_size"):
                        self.assertEqual(len(value), 2)
                        self.assertTrue(
                            all(isinstance(axis, int) and axis >= 1
                                for axis in value)
                        )
                    elif prop == "container_sizes":
                        self.assertTrue(value)
                        for size in value:
                            self.assertEqual(len(size), 2)
                    elif prop in ("equipment_type", "slot_type"):
                        # Enum name, or raw ordinal without evidence.
                        self.assertIsInstance(value, (str, int))
                        self.assertTrue(value)
                    else:
                        self.assertIsInstance(value, str)
                        self.assertTrue(
                            value or prop == "Deposit resources"
                        )  # Legacy caches used blank for an unspecified deposit list.

    def test_health_and_scan(self):
        self.assertEqual(self.entity("Peeper")["Health"], "20")
        self.assertEqual(self.entity("Stalker")["Health"], "300")
        self.assertEqual(self.entity("Stalker")["Bite damage"], "20")
        self.assertEqual(float(self.data["by_tech"]["Peeper"]["Scan time (s)"]), 2)

    def test_outcrops_retain_ordered_chance_semantics(self):
        data = self.entity("SandstoneChunk")
        self.assertEqual(data["Possible drops"], "Gold, Silver ore, Lead")
        self.assertEqual(
            data["Drop chance parameters"],
            "Gold: 0.25; Silver ore: 0.5; fallback: Lead",
        )
        self.assertIn("Ordered", data["Drop rule"])

    def test_drillable_piece_count_and_upper_exclusive_yield(self):
        data = self.entity("DrillableTitanium")
        self.assertEqual(data["Deposit mesh pieces"], "8")
        self.assertEqual(data["Yield per broken piece"], "1–2")
        self.assertEqual(data["Whole deposit yield"], "8–16")


if __name__ == "__main__":
    unittest.main()
