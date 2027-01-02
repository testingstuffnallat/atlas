"""Synthetic planning evidence; no copied game definitions or content."""

import json
from pathlib import Path
import tempfile
import unittest
from extract_planning import extract, scanner_targets


class PlanningExtractionTests(unittest.TestCase):
    def test_rules_are_read_from_selected_evidence_and_missing_rules_stay_unknown(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            evidence = root / "code"
            dump = root / "dump"
            evidence.mkdir()
            dump.mkdir()
            (evidence / "TechType.cs").write_text(
                "Ore = 1,\nPart = 2,\nFragment = 3,\nFuel = 4,\nLegacy = 5,\nBaseLegacy = 6,\nTwinA = 7,\nTwinB = 8,\n", encoding="utf-8"
            )
            (evidence / "MapRoomFunctionality.cs").write_text(
                "scanRange = Mathf.Min(90f, 30f + count * 20f);\nscanInterval = Mathf.Max(2f, 12f - count * 3f);",
                encoding="utf-8",
            )
            (evidence / "BaseBioReactor.cs").write_text(
                "Dictionary<TechType, float> charge = new() { { TechType.Fuel, 123f }, { TechType.Ore, 10f } };\npublic const float powerPerSecond = 2f;",
                encoding="utf-8",
            )
            (evidence / "DayNightCycle.cs").write_text(
                "public const float kDayLengthSeconds = 100f;", encoding="utf-8"
            )
            (dump / "PDAData.txt").write_text(
                "\tList`1 defaultTech\n\t\tArray Array\n\t\t\t\tSInt32 data = 1\n\tList`1 scanner\n\t\tArray Array\n\t\t\t[0]\n\t\t\t\tSInt32 key = 3\n\t\t\t\tSInt32 blueprint = 2\n\t\t\t\tSInt32 totalFragments = 5\n\t\t\t\tfloat scanTime = 7\n\t\t\t\tbool isFragment = True\r\n",
                encoding="utf-8",
            )
            (dump / "MapRoomFunctionality.txt").write_text(
                "\tGameObject[] upgradeSlots\n\t\tArray Array\n\t\tint size = 3\n",
                encoding="utf-8",
            )
            (root / "language.json").write_text(
                '{"Part":"Test component","Legacy":"Deprecated","BaseLegacy":"Legacy","TwinA":"Twin","TwinB":"Twin"}', encoding="utf-8"
            )
            (root / "published").mkdir()
            (root / "published" / "overlay-sites.json").write_text(
                json.dumps(
                    {
                        "sites": [
                            {
                                "kind": "DataBox",
                                "properties": {"TechType": "Part"},
                                "id": "box",
                                "name": "Test box",
                                "position_xyz": [1, 2, 3],
                            }
                        ]
                    }
                ),
                encoding="utf-8",
            )
            (root / "build").mkdir()
            (root / "build" / "events.json").write_text(
                json.dumps(
                    {
                        "events": [
                            {
                                "id": "Goal",
                                "title": "Goal",
                                "blueprint_unlocks": [
                                    {"tech": "Ore", "mode": 1},
                                    {"tech": "Ore", "mode": 1},
                                    {"tech": "Missing", "mode": 1},
                                ],
                                "effects": [
                                    "Unlock blueprint: Ore.",
                                    "Add blueprint to PDA list: Test component.",
                                    "Add scanner blueprint progress/unlockable: Legacy.",
                                    "Add scanner blueprint progress/unlockable: Twin.",
                                ],
                            }
                        ]
                    }
                ),
                encoding="utf-8",
            )
            (root / "TechData.txt").write_text(
                json.dumps({"entries": [{"techType": 4, "itemSize": {"x": 2, "y": 2}}]}),
                encoding="utf-8",
            )
            result = extract(
                evidence,
                dump,
                root / "language.json",
                root / "planning.json",
                # Overlay sites and events in different context
                # directories: both must be found per file.
                [root / "build", root / "published"],
                root / "TechData.txt",
            )
            self.assertEqual(
                result["scanner"],
                {
                    "range": [90, 30, 20],
                    "interval": [2, 12, 3],
                    "upgrade_slots": 3,
                    "targets": [],
                    "target_entities": {},
                },
            )
            self.assertEqual(result["default_blueprints"], ["Ore"])
            self.assertTrue(result["databox_sites_present"])
            self.assertEqual(
                result["blueprints"]["Part"][0],
                {"kind": "scan", "tech": "Fragment", "count": 5, "seconds": 7.0, "is_fragment": True, "locked": False, "min_fragments": 0, "max_fragments": 0, "destroy_after_scan": False, "encyclopedia": None, "unlock_story_goal": None},
            )
            self.assertEqual(result["blueprints"]["Part"][1]["source"], "databox")
            self.assertEqual(
                [r for r in result["blueprints"]["Ore"] if r["kind"] == "event"],
                [{"kind": "event", "id": "Goal", "name": "Goal", "mode": 1}],
            )
            self.assertEqual(
                [r for r in result["blueprints"]["Part"] if r["kind"] == "event"],
                [{"kind": "event", "id": "Goal", "name": "Goal", "mode": 0}],
            )
            self.assertNotIn("Missing", result["blueprints"])
            # A label shared with a deprecated tech id resolves to
            # the labelled tech, not ambiguous; a label shared by
            # two techs stays unmapped.
            self.assertEqual(
                [r for r in result["blueprints"]["BaseLegacy"] if r["kind"] == "event"],
                [{"kind": "event", "id": "Goal", "name": "Goal", "mode": 0}],
            )
            self.assertNotIn("TwinA", result["blueprints"])
            self.assertNotIn("TwinB", result["blueprints"])
            self.assertEqual(result["fuels"]["bioreactor"]["Fuel"], 123)
            self.assertEqual(result["fuel_item_sizes"], {"Fuel": [2, 2], "Ore": [1, 1]})
            self.assertIsNone(result["day"]["sunrise"])
            self.assertEqual(result["temperature"]["biomes"], {})
            self.assertEqual(
                json.loads((root / "planning.json").read_text(encoding="utf-8"))[
                    "names"
                ]["Part"],
                "Test component",
            )


class ScannerTargetTests(unittest.TestCase):
    def test_large_deposit_tracker_override_maps_entity_to_small_material(self):
        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp) / "capability-prefabs" / "drillablecopper"
            folder.mkdir(parents=True)
            (folder / "assets.xml").write_text(
                "<Assets>"
                "<Asset><Type>MonoBehaviour</Type><Name>ResourceTracker</Name>"
                "<PathID>11</PathID></Asset>"
                "<Asset><Type>MonoBehaviour</Type><Name>PrefabIdentifier</Name>"
                "<PathID>22</PathID></Asset>"
                "<Asset><Type>MonoBehaviour</Type><Name>TechTag</Name>"
                "<PathID>33</PathID></Asset>"
                "</Assets>",
                encoding="utf-8",
            )
            (folder / "11.txt").write_text(
                "MonoBehaviour Base\n"
                "\tSInt32 overrideTechType = 7\n"
                "\tPPtr<PrefabIdentifier> prefabIdentifier\n"
                "\t\tint m_FileID = 0\n"
                "\t\tSInt64 m_PathID = 22\n",
                encoding="utf-8",
            )
            (folder / "22.txt").write_text(
                'MonoBehaviour Base\n\tstring classId = "large-copper"\n',
                encoding="utf-8",
            )
            (folder / "33.txt").write_text(
                "MonoBehaviour Base\n\tSInt32 type = 72\n",
                encoding="utf-8",
            )
            targets, entities = scanner_targets(
                Path(temp),
                {7: "Copper", 72: "DrillableCopper"},
                {},
            )
            self.assertEqual(targets, ["Copper"])
            self.assertEqual(entities, {"large-copper": ["Copper"]})


class PlanningValidationTests(unittest.TestCase):
    def test_records_the_game_discards_do_not_become_routes(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            evidence = root / "code"
            dump = root / "dump"
            evidence.mkdir()
            dump.mkdir()
            (evidence / "TechType.cs").write_text(
                "None = 0,\nOre = 1,\nPart = 2,\nFragment = 3,\nOther = 4,\n",
                encoding="utf-8",
            )
            (dump / "PDAData.txt").write_text(
                "\tList`1 defaultTech\n\t\tArray Array\n"
                "\t\t\t\tSInt32 data = 0\n\t\t\t\tSInt32 data = 1\n\t\t\t\tSInt32 data = 1\n"
                "\tList`1 scanner\n\t\tArray Array\n"
                "\t\t\t[0]\n\t\t\t\tSInt32 key = 3\n\t\t\t\tSInt32 blueprint = 2\n\t\t\t\tSInt32 totalFragments = 99\n"
                "\t\t\t[1]\n\t\t\t\tSInt32 key = 3\n\t\t\t\tSInt32 blueprint = 4\n\t\t\t\tSInt32 totalFragments = 1\n"
                "\t\t\t[2]\n\t\t\t\tSInt32 key = 0\n\t\t\t\tSInt32 blueprint = 4\n"
                "\tList`1 compoundTech\n\t\tArray Array\n"
                "\t\t\t[0]\n\t\t\t\tSInt32 techType = 2\n\t\t\t\tList`1 dependencies\n\t\t\t\t\tArray Array\n"
                "\t\t\t\t\t\tSInt32 data = 0\n\t\t\t\t\t\tSInt32 data = 1\n\t\t\t\t\t\tSInt32 data = 1\n"
                "\t\t\t[1]\n\t\t\t\tSInt32 techType = 2\n\t\t\t\tList`1 dependencies\n\t\t\t\t\tArray Array\n"
                "\t\t\t\t\t\tSInt32 data = 4\n"
                "\t\t\t[2]\n\t\t\t\tSInt32 techType = 4\n\t\t\t\tList`1 dependencies\n\t\t\t\t\tArray Array\n"
                "\t\t\t\t\t\tSInt32 data = 0\n",
                encoding="utf-8",
            )
            (root / "language.json").write_text("{}", encoding="utf-8")
            result = extract(
                evidence, dump, root / "language.json", root / "planning.json"
            )
            self.assertEqual(result["default_blueprints"], ["Ore"])
            self.assertFalse(result["databox_sites_present"])
            self.assertEqual(
                [(r["kind"], r.get("count")) for r in result["blueprints"]["Part"]],
                [("scan", 30), ("compound", None)],
            )
            self.assertEqual(result["blueprints"]["Part"][1]["requires"], ["Ore"])
            self.assertNotIn("Other", result["blueprints"])
