"""Current-story selection and Below Zero-specific conditions stay source-derived."""

import json
from pathlib import Path
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from below_zero_reference import _concise_event_title, select_current_pda, extract_events, parse
from extract_field_guide import survival_rules


def header(name):
    return "MonoBehaviour Base\n\tstring m_Name = " + json.dumps(name) + "\n"


def ptr(kind, name, ident, depth=1):
    t = "\t" * depth
    return f"{t}PPtr<{kind}> {name}\n{t}\tint m_FileID = 0\n{t}\tSInt64 m_PathID = {ident}\n"


class BelowZeroReferenceTests(unittest.TestCase):
    def fixture(self, folder):
        rows = [
            ("Player", 1, header("") + ptr("GameData", "gameDataV2", 100)),
            (
                "GameDataV2",
                100,
                header("GameDataV2")
                + ptr("PDAData", "pdaData", 200)
                + ptr("StoryGoalManager", "storySubSystemPrefab", 300),
            ),
            ("PDAData", 199, header("PDAData") + '\tstring obsolete = "old"\n'),
            (
                "PDADataV2",
                200,
                header("PDADataV2")
                + '\tList`1 log\n\t\tArray Array\n\t\tint size = 6\n\t\t\t[0]\n\t\t\tEntryData data\n\t\t\t\tstring key = "CurrentLog"\n\t\t\t[1]\n\t\t\tEntryData data\n\t\t\t\tstring key = "Test_Radio1"\n\t\t\t[2]\n\t\t\tEntryData data\n\t\t\t\tstring key = "Test_Radio2"\n\t\t\t[3]\n\t\t\tEntryData data\n\t\t\t\tstring key = "Call_Test1"\n\t\t\t[4]\n\t\t\tEntryData data\n\t\t\t\tstring key = "Contest_Log"\n\t\t\t[5]\n\t\t\tEntryData data\n\t\t\t\tstring key = "Call_Alan_PrecursorArtifact_found3"\n',
            ),
            (
                "StoryGoalManager",
                300,
                header("") + ptr("BranchingGoalTracker", "branchingGoalTracker", 400),
            ),
            (
                "BranchingGoalTracker",
                400,
                header("") + ptr("BranchingGoalData", "goalData", 500),
            ),
            (
                "BranchingGoalData2",
                500,
                header("BranchingGoalData2")
                + '\tBranchingGoal[] goals\n\t\tArray Array\n\t\tint size = 1\n\t\t\t[0]\n\t\t\tBranchingGoal data\n\t\t\t\tstring trigger = "Trigger"\n\t\t\t\tstring branchOnStoryGoal = "Choice"\n\t\t\t\tStoryGoal triggerIfTrue\n\t\t\t\t\tfloat delay = 2\n\t\t\t\t\tstring key = "TrueGoal"\n\t\t\t\t\tSInt32 goalType = 3\n\t\t\t\tStoryGoal triggerIfFalse\n\t\t\t\t\tfloat delay = 3\n\t\t\t\t\tstring key = "FalseGoal"\n\t\t\t\t\tSInt32 goalType = 3\n',
            ),
            (
                "PrecursorTeleporterActivationTerminal",
                600,
                header("")
                + '\tStoryGoal onUseGoal\n\t\tstring key = "Test_Radio1"\n'
                + '\tStoryGoal disableOnGoal\n\t\tstring key = "Test_Radio2"\n'
                + '\tStoryGoal onUseGoal\n\t\tstring key = ""\n',
            ),
        ]
        root = ET.Element("Assets")
        for name, ident, text in rows:
            entry = ET.SubElement(root, "Asset")
            for k, v in [
                ("Name", name),
                ("PathID", str(ident)),
                ("Source", "/private/CAB-current"),
                ("Type", "MonoBehaviour"),
            ]:
                ET.SubElement(entry, k).text = v
            (folder / f"{name} @{ident}.txt").write_text(text, encoding="utf-8")
        ET.ElementTree(root).write(folder / "assets.xml")
        (folder / "source-links.json").write_text("{}")
        (folder / "TechType.cs").write_text("public enum TechType {\n None = 0,\n}\n")
        dialogue = "First line of dialogue\nSecond line of dialogue"
        (folder / "English.json").write_text(json.dumps({"CurrentLog": "Current message", "Call_Alan_PrecursorArtifact_found3": dialogue, "Log_Call_Alan_PrecursorArtifact_found3": dialogue}))

    def test_current_data_and_branch_polarity(self):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            self.fixture(folder)
            pda = select_current_pda(folder)
            self.assertIn("CurrentLog", pda.read_text())
            result = extract_events(
                folder,
                pda,
                folder / "English.json",
                folder / "TechType.cs",
                folder / "out",
            )
            records = {e["id"]: e for e in result["events"]}
            self.assertEqual(
                set(records),
                {
                    "CurrentLog",
                    "TrueGoal",
                    "FalseGoal",
                    "Test_Radio1",
                    "Contest_Log",
                    "Call_Alan_PrecursorArtifact_found3",
                },
            )
            # Referenced empty placeholder: published with internal
            # metadata only, no title suffix, no invented route.
            # Listener-only placeholder stays hidden.
            self.assertTrue(records["Test_Radio1"]["placeholder"])
            self.assertNotIn("(Placeholder)", records["Test_Radio1"]["title"])
            self.assertEqual(records["Test_Radio1"]["message"], "No message text.")
            self.assertIn(
                "PrecursorTeleporterActivationTerminal field onUseGoal",
                records["Test_Radio1"]["conditions"][0],
            )
            self.assertEqual(records["Test_Radio1"]["routes"], [])
            self.assertNotIn("placeholder", records["CurrentLog"])
            # Unreferenced empty delimited test token stays hidden;
            # Contest_Log is not a test token.
            self.assertNotIn("Call_Test1", records)
            self.assertNotIn("placeholder", records["Contest_Log"])
            self.assertEqual(
                records["TrueGoal"]["routes"][0]["required"], ["Trigger", "Choice"]
            )
            self.assertEqual(records["FalseGoal"]["routes"][0]["required"], ["Trigger"])
            self.assertEqual(records["FalseGoal"]["routes"][0]["forbidden"], ["Choice"])
            self.assertEqual(result["story_version"], 2)
            call = records["Call_Alan_PrecursorArtifact_found3"]
            self.assertEqual(call["title"], "Call Alan Precursor Artifact found3")
            self.assertIn("Second line of dialogue", call["message"])

    def test_dialogue_localization_is_not_used_as_title(self):
        dialogue = "A long spoken line that repeats the message exactly"
        self.assertEqual(_concise_event_title("Call_Example_found2", [dialogue], dialogue), "Call Example found2")
        self.assertEqual(_concise_event_title("RealLog", ["A concise heading"], dialogue), "A concise heading")

    def test_incomplete_unity_array_is_rejected(self):
        node = parse(
            "MonoBehaviour Base\n\tThing[] values\n\t\tArray Array\n\t\tint size = 1\n"
        )
        with self.assertRaises(ValueError):
            node.child("values").array()

    def test_separate_survival_methods_may_reuse_decompiler_temporaries(self):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            (folder / "Survival.cs").write_text("""float UpdateFood(float timePassed) {
 float temp = timePassed / 2500f * 100f;
 food = Mathf.Clamp(food - temp, 0f, 200f);
}
float UpdateWater(float timePassed) {
 float temp = timePassed / 1800f * 100f;
 water = Mathf.Clamp(water - temp, 0f, 100f);
}""")
            rules = survival_rules(folder)
            self.assertEqual(rules["food_per_second"], 100 / 2500)
            self.assertEqual(rules["water_per_second"], 100 / 1800)
