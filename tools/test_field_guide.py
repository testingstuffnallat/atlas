"""Authored fixtures only: food/replenishment extraction never ships game data."""

import json
from pathlib import Path
import tempfile
import unittest
from extract_field_guide import containment_capacity_from_code, extract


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
                {
                    "food_per_second": 0.05,
                    "water_per_second": 0.1,
                    "decay_floor": -12,
                    "food_cap": 200,
                    "water_cap": 100,
                },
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

    def test_production_rules_eggs_harvest_and_creature_outputs(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            code = root / "code"
            code.mkdir()
            (code / "WaterParkCreatureData.cs").write_text(
                "public float growingPeriod => daysToGrow * 100f;", encoding="utf-8"
            )
            (code / "CreatureEgg.cs").write_text(
                "float GetHatchDuration() { return 90f * daysBeforeHatching; }",
                encoding="utf-8",
            )
            (code / "Stalker.cs").write_text(
                "void OnShinyPickedUp(){ if(Random.value < hardness && Random.value < 0.5f) LoseTooth(); HardnessMixin.GetHardness(x); }",
                encoding="utf-8",
            )
            (code / "SeaTreaderSounds.cs").write_text(
                "void SpawnChunks(){ Physics.Raycast(); }", encoding="utf-8"
            )
            (root / "planning.json").write_text(
                json.dumps({"tech_ids": {"Plant": 1, "Seed": 2, "Fish": 3, "Egg": 4}}),
                encoding="utf-8",
            )
            breakable = {
                "prefabTechType": 1,
                "chance": 0.3,
                "defaultPrefabTechType": 2,
                "hitsToBreak": 3,
            }
            # Full document: two ordered list entries plus the default.
            # Flattened scalars above retain only Plant and Seed, so Fish
            # proves later prefabList entries are not dropped.
            breakable_document = (
                "\tList`1 prefabList\n"
                "\t\t[0]\n\t\t\tSInt32 prefabTechType = 1\n\t\t\t\tfloat chance = 0.3\n"
                "\t\t[1]\n\t\t\tSInt32 prefabTechType = 3\n\t\t\t\tfloat chance = 0.5\n"
                "\tSInt32 defaultPrefabTechType = 2\n"
                "\tSInt32 numChances = 1\n"
                "\tSInt32 hitsToBreak = 3\n"
            )
            data = {
                "by_tech": {
                    "Seed": {"scalars": {"Eatable": {"foodValue": 5}, "Plantable": {"plantTechType": 1}, "GrowingPlant": {"plantTechType": 1, "growthDuration": 60}}},
                    "Plant": {"scalars": {"LiveMixin": {"health": 45}}},
                    "Knife": {"scalars": {"Knife": {"damage": 20}}},
                    "Egg": {"scalars": {"CreatureEgg": {"creatureType": 3, "daysBeforeHatching": 2}}},
                    "Fish": {"scalars": {}},
                    "Stalker": {
                        "scalars": {"Stalker": {"m_PathID": 10}},
                        "documents": {"Stalker": ["PPtr<GameObject> toothPrefab\n SInt64 m_PathID = 99"]},
                    },
                    "StalkerTooth": {"scalars": {"Pickupable": {"m_PathID": 99}}},
                    "ScrapMetal": {"scalars": {"HardnessMixin": {"hardness": 0.5}}},
                    "SeaTreader": {"scalars": {"SeaTreaderSounds": {"minChunksNum": 0, "maxChunksNum": 1}, "BreakableResource": breakable}, "documents": {"BreakableResource": [breakable_document]}},
                    "ShaleChunk": {"scalars": {"BreakableResource": dict(breakable)}, "documents": {"BreakableResource": [breakable_document]}},
                }
            }
            (root / "encyclopedia-prefab-data.json").write_text(json.dumps(data), encoding="utf-8")
            tech = root / "TechData.txt"
            tech.write_text(json.dumps({"entries": [{"techType": 1, "harvestType": 3, "harvestOutput": 2, "harvestFinalCutBonus": 3}]}), encoding="utf-8")
            result = extract(root, code, root / "output.json", tech)
            by = {(r["tech"], r["category"]): r for r in result["resources"]}
            self.assertEqual(by[("StalkerTooth", "creature-produced")]["inputs"][0]["hardness"], 0.5)
            self.assertEqual(by[("ShaleChunk", "creature-produced")]["statistics"]["chunk_yields"], ["Plant", "Fish", "Seed"])
            self.assertEqual(by[("ShaleChunk", "creature-produced")]["statistics"]["drop_rolls"], 1)
            self.assertEqual(by[("Egg", "hatching")]["statistics"]["hatch_seconds"], 180)
            self.assertEqual(by[("Fish", "hatching")]["inputs"][0]["tech"], "Egg")
            harvest = by[("Plant", "harvest")]
            self.assertEqual(harvest["statistics"]["knife_damage"], 20)
            self.assertEqual(harvest["statistics"]["knife_cuts"], [3])
            self.assertEqual(harvest["statistics"]["final_cut_bonus"], 3)
            self.assertEqual(harvest["outputs"][0]["tech"], "Seed")

    def test_containment_slots_use_inventory_width(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            code = root / "code"
            code.mkdir()
            (code / "WaterPark.cs").write_text(
                "int GetMaxCreatureCount() { return isLarge ? 18 : 10; }",
                encoding="utf-8",
            )
            (root / "planning.json").write_text(
                json.dumps({"tech_ids": {"Big": 1, "Small": 2, "Explicit": 3}}),
                encoding="utf-8",
            )
            breed = {"canBreed": True, "daysToGrow": 1}
            data = {"by_tech": {
                "Big": {"scalars": {"Big_WaterParkCreatureData": dict(breed)}},
                "Small": {"scalars": {"Eatable": {"foodValue": 1}, "GrowingPlant": {"growthDuration": 10}, "Small_WaterParkCreatureData": dict(breed)}},
                "Explicit": {"scalars": {"Explicit_WaterParkCreatureData": dict(breed)}},
            }}
            (root / "encyclopedia-prefab-data.json").write_text(json.dumps(data), encoding="utf-8")
            tech = root / "TechData.txt"
            tech.write_text(json.dumps({"entries": [
                {"techType": 1, "itemSize": {"x": 4, "y": 4}},
                {"techType": 3, "itemSize": {"x": 2, "y": 2}},
            ]}), encoding="utf-8")
            result = extract(root, code, root / "output.json", tech)
            by = {r["tech"]: r["statistics"] for r in result["resources"] if r["category"] == "breeding"}
            self.assertEqual(by["Big"]["containment_slots"], 4)
            self.assertEqual(by["Small"]["containment_slots"], 1)
            self.assertEqual(by["Explicit"]["containment_slots"], 2)
            self.assertEqual(by["Big"]["containment_capacity"], 10)
            self.assertEqual(by["Big"]["containment_capacity_large"], 18)

    def test_containment_capacity_anchoring_and_polarity(self):
        self.assertEqual(
            containment_capacity_from_code(
                "int account = x ? 1 : 0; maxCreatures = large ? 20 : 10;"
            ),
            (10, 20),
        )
        self.assertEqual(
            containment_capacity_from_code("capacity = small ? 10 : 20;"), (10, 20)
        )
        self.assertEqual(
            containment_capacity_from_code("return creatureCount > 0 ? 1 : 0;"),
            (None, None),
        )
        self.assertEqual(
            containment_capacity_from_code("capacity = isLarge ? 5 : 10;"),
            (None, None),
        )

    def test_empty_food_coverage_fails_instead_of_publishing(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "encyclopedia-prefab-data.json").write_text(
                json.dumps({"by_tech": {"Plant": {"scalars": {}}}}),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "no food or garden"):
                extract(root, root, root / "output.json")

    def test_gas_pod_production_does_not_shadow_output_path(self):
        # Regression: the GasoPod loop reused the name `output` for
        # its produced tech, overwriting the destination path, so a
        # real import crashed at the final write with
        # "'NoneType' object has no attribute 'parent'".
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            code = root / "code"
            code.mkdir()
            (root / "encyclopedia-prefab-data.json").write_text(
                json.dumps(
                    {
                        "by_tech": {
                            "Fruit": {
                                "scalars": {
                                    "Eatable": {"foodValue": 10},
                                    "GrowingPlant": {"growthDuration": 100},
                                }
                            },
                            "GasPlant": {
                                "scalars": {
                                    "GasoPod": {
                                        "minTimeBetweenPayloads": 5,
                                        "scaredTriggerValue": 1,
                                    }
                                }
                            },
                        }
                    }
                ),
                encoding="utf-8",
            )
            result = extract(root, code, root / "output.json")
            self.assertTrue((root / "output.json").is_file())
            gas = next(
                r
                for r in result["resources"]
                if r["tech"] == "GasPlant" and r["category"] != "unknown"
            )
            self.assertIsNone(gas["statistics"]["output_tech"])

    def test_missing_reference_data_reports_import_requirement(self):
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaisesRegex(ValueError, "Encyclopedia"):
                extract(Path(temp), Path(temp), Path(temp) / "output.json")


if __name__ == "__main__":
    unittest.main()
