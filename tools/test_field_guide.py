"""Authored fixtures only: food/replenishment extraction never ships game data."""

import json
from pathlib import Path
import tempfile
import unittest
from extract_field_guide import extract


class FieldGuideTests(unittest.TestCase):
    def test_food_growth_join_and_unknowns(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            code = root / "code"
            code.mkdir()
            (code / "Survival.cs").write_text(
                "float a = timePassed / 200f * 10f; food = Mathf.Clamp(food - a, 0f, 200f); float b = timePassed / 100f * 10f; water = Mathf.Clamp(water - b, 0f, 100f);",
                encoding="utf-8",
            )
            (code / "Eatable.cs").write_text(
                "return Mathf.Max(foodValue - age * kDecayRate, -12f); return Mathf.Max(waterValue - age * kDecayRate, -12f);",
                encoding="utf-8",
            )
            (code / "FruitPlant.cs").write_text(
                "fruits[i].SetPickedState(newPickedState: true); timeNextFruit = DayNightCycle.main.timePassedAsFloat;",
                encoding="utf-8",
            )
            (root / "planning.json").write_text(
                json.dumps({"names": {"Fruit": "Test fruit"}, "tech_ids": {"Tree": 4}}),
                encoding="utf-8",
            )
            data = {
                "by_tech": {
                    "Seed": {
                        "scalars": {
                            "Plantable": {
                                "plantTechType": 4,
                                "aboveWater": True,
                                "underwater": False,
                            },
                            "GrowingPlant": {"plantTechType": 4, "growthDuration": 400},
                        }
                    },
                    "Fruit": {
                        "scalars": {
                            "Eatable": {
                                "foodValue": 20,
                                "waterValue": -3,
                                "decomposes": True,
                                "kDecayRate": 0.1,
                            },
                            "Plantable": {"plantTechType": 4},
                        }
                    },
                    "Tree": {
                        "scalars": {"FruitPlant": {"fruitSpawnInterval": 60}},
                        "documents": {
                            "FruitPlant": [
                                "PickPrefab[] fruits\n Array Array\n int size = 3"
                            ]
                        },
                    },
                    "Unknown": {"scalars": {}},
                }
            }
            (root / "encyclopedia-prefab-data.json").write_text(
                json.dumps(data), encoding="utf-8"
            )
            result = extract(root, code, root / "output.json")
            fruit = next(f for f in result["foods"] if f["tech"] == "Fruit")
            self.assertEqual(fruit["name"], "Test fruit")
            self.assertEqual(fruit["growth_seconds"], 400)
            self.assertEqual(fruit["fruit_interval"], 60)
            self.assertEqual(fruit["harvest_count"], 1)
            self.assertEqual(fruit["fruit_capacity"], 3)
            self.assertEqual(fruit["water"], -3)
            mature = next(
                r
                for r in result["resources"]
                if r["tech"] == "Tree" and r["category"] == "grow"
            )
            self.assertEqual(mature["statistics"]["growth_seconds"], 400)
            self.assertIsNone(fruit["land"])
            self.assertEqual(
                result["survival"],
                {"food_per_second": 0.05, "water_per_second": 0.1, "decay_floor": -12},
            )
            self.assertEqual(
                next(
                    r["category"] for r in result["resources"] if r["tech"] == "Unknown"
                ),
                "unknown",
            )
            self.assertEqual(
                json.loads((root / "output.json").read_text(encoding="utf-8"))[
                    "schema_version"
                ],
                1,
            )

    def test_breeding_is_derived_without_guessing_missing_period(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            code = root / "code"
            code.mkdir()
            (code / "WaterParkCreatureData.cs").write_text(
                "public float growingPeriod => daysToGrow * 100f;", encoding="utf-8"
            )
            (code / "WaterParkCreature.cs").write_text(
                "breedInterval = data.growingPeriod * 0.5f;", encoding="utf-8"
            )
            (root / "encyclopedia-prefab-data.json").write_text(
                json.dumps(
                    {
                        "by_tech": {
                            "Fish": {
                                "scalars": {
                                    "Eatable": {"foodValue": 10},
                                    "GrowingPlant": {"growthDuration": 100},
                                    "Fish_WaterParkCreatureData": {
                                        "daysToGrow": 2,
                                        "canBreed": True,
                                    },
                                    "CreatureDeath": {
                                        "respawn": True,
                                        "respawnOnlyIfKilledByCreature": True,
                                        "respawnInterval": 45,
                                    },
                                }
                            },
                            "Other": {
                                "scalars": {
                                    "Other_WaterParkCreatureData": {"canBreed": True}
                                }
                            },
                            "Dead": {"scalars": {"CreatureDeath": {"respawn": False}}},
                        }
                    }
                ),
                encoding="utf-8",
            )
            result = extract(root, code, root / "output.json")
            fish = next(
                r
                for r in result["resources"]
                if r["tech"] == "Fish" and r["category"] == "breeding"
            )
            self.assertEqual(fish["statistics"]["maturity_seconds"], 200)
            self.assertEqual(fish["statistics"]["breeding_interval_seconds"], 100)
            other = next(r for r in result["resources"] if r["tech"] == "Other")
            self.assertIsNone(other["statistics"]["maturity_seconds"])
            self.assertEqual(
                next(r["category"] for r in result["resources"] if r["tech"] == "Dead"),
                "consumed",
            )
            self.assertTrue(
                next(
                    r
                    for r in result["resources"]
                    if r["tech"] == "Fish" and r["category"] == "regrow"
                )["statistics"]["requires_creature_kill"]
            )

    def test_map_links_follow_harvest_and_planting_ids(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            code = root / "code"
            code.mkdir()
            (root / "planning.json").write_text(
                json.dumps(
                    {
                        "tech_ids": {
                            "Seed": 1,
                            "Cluster": 2,
                            "Plant": 3,
                            "Fruit": 4,
                            "Cutting": 5,
                        }
                    }
                ),
                encoding="utf-8",
            )
            (root / "metadata.json").write_text(
                json.dumps({"types": [{"tech": "Cluster"}, {"tech": "Plant"}]}),
                encoding="utf-8",
            )
            (root / "encyclopedia-prefab-data.json").write_text(
                json.dumps(
                    {
                        "by_tech": {
                            "Seed": {
                                "scalars": {
                                    "Plantable": {"plantTechType": 3},
                                    "GrowingPlant": {
                                        "plantTechType": 3,
                                        "growthDuration": 800,
                                    },
                                }
                            },
                            "Fruit": {
                                "scalars": {
                                    "Plantable": {"plantTechType": 4},
                                    "Eatable": {"foodValue": 10},
                                }
                            },
                            "Cutting": {
                                "scalars": {"Plantable": {"plantTechType": 99}}
                            },
                        }
                    }
                ),
                encoding="utf-8",
            )
            tech = root / "TechData.txt"
            tech.write_text(
                json.dumps(
                    {
                        "entries": [
                            {"techType": 4, "harvestOutput": 1},
                            {"techType": 2, "harvestOutput": 5},
                        ]
                    }
                ),
                encoding="utf-8",
            )
            rows = {
                f["tech"]: f
                for f in extract(root, code, root / "output.json", tech)["foods"]
            }
            self.assertEqual(rows["Seed"]["map_tech"], "Plant")
            self.assertEqual(rows["Fruit"]["map_tech"], "Plant")
            self.assertEqual(rows["Fruit"]["plant_tech"], "Plant")
            self.assertEqual(rows["Fruit"]["growth_seconds"], 800)
            self.assertEqual(rows["Cutting"]["map_tech"], "Cluster")

    def test_empty_food_coverage_fails_instead_of_publishing(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "encyclopedia-prefab-data.json").write_text(
                json.dumps({"by_tech": {"Plant": {"scalars": {}}}}),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "no food or garden"):
                extract(root, root, root / "output.json")

    def test_missing_reference_data_reports_import_requirement(self):
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaisesRegex(ValueError, "Encyclopedia"):
                extract(Path(temp), Path(temp), Path(temp) / "output.json")


if __name__ == "__main__":
    unittest.main()
