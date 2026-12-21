import json
import tempfile
import unittest
import zipfile
from pathlib import Path

import event_reachability_audit as audit


def dump(component_fields):
    return "MonoBehaviour Base\n" + component_fields


class ParseDumpTests(unittest.TestCase):
    def test_pda_catalogue_definition_only(self):
        rows = audit.parse_dump(
            dump('\tList`1 log\n\t\tstring key = "Test_Radio1"\n'),
            "PDAData",
            "main.unity.bundle",
        )
        self.assertEqual(
            [(r["key"], r["kind"]) for r in rows], [("Test_Radio1", "definition")]
        )

    def test_goal_table_definition_and_required(self):
        rows = audit.parse_dump(
            dump(
                '\tCompoundGoal[] goals\n\t\tstring key = "RadioSunbeam1"\n'
                '\t\tstring data = "OnPlayRadioSunbeam1"\n'
            ),
            "CompoundGoalData",
            "main.unity.bundle",
        )
        kinds = {(r["key"], r["kind"]) for r in rows}
        self.assertIn(("RadioSunbeam1", "trigger"), kinds)
        self.assertIn(("OnPlayRadioSunbeam1", "required"), kinds)

    def test_serialized_story_goal_is_trigger(self):
        rows = audit.parse_dump(
            dump(
                "\tStoryGoal goal\n"
                '\t\tstring key = "Precursor_Gun_DataDownload1"\n'
                "\t\tfloat delay = 0\n"
                '\t\t\tstring data = "Precursor_Gun_DataDownload1"\n'
                "\tstring other = \"x\"\n"
            ),
            "StoryHandTarget",
            "precursor.bundle",
        )
        kinds = {(r["key"], r["kind"]) for r in rows}
        self.assertIn(("Precursor_Gun_DataDownload1", "trigger"), kinds)
        self.assertIn(("Precursor_Gun_DataDownload1", "required"), kinds)

    def test_trigger_listener_unclassified_fields(self):
        rows = audit.parse_dump(
            dump(
                '\tstring triggerGoal = "A"\n'
                '\tstring disableOnGoal = "B"\n'
                '\tstring someGoalThing = "C"\n'
                '\tstring unrelated = "D"\n'
            ),
            "GoalTrigger",
            "scene.bundle",
        )
        self.assertEqual(
            {(r["key"], r["kind"]) for r in rows},
            {("A", "trigger"), ("B", "listener"), ("C", "unclassified")},
        )

    def test_on_goal_unlock_is_listener_not_trigger(self):
        rows = audit.parse_dump(
            dump('\tstring goal = "Goal_Disable_Gun"\n'),
            "OnGoalUnlockData",
            "main.unity.bundle",
        )
        self.assertEqual(rows[0]["kind"], "listener")


class ReportTests(unittest.TestCase):
    def test_verdicts_never_claim_deprecated(self):
        rows = [
            {"key": "A", "kind": "definition", "component": "PDAData",
             "field": "log.key", "source": "s"},
            {"key": "B", "kind": "listener", "component": "X",
             "field": "disableOnGoal", "source": "s"},
            {"key": "C", "kind": "trigger", "component": "Y",
             "field": "goal", "source": "s"},
        ]
        goals, summary = audit.build_report(rows, {"A": 2}, extra_keys=["D"])
        self.assertEqual(goals["A"]["verdict"], "definition-only")
        self.assertEqual(goals["A"]["assembly_literal_count"], 2)
        self.assertEqual(goals["B"]["verdict"], "referenced-no-trigger")
        self.assertEqual(goals["C"]["verdict"], "trigger-evidence")
        self.assertEqual(goals["D"]["verdict"], "no-evidence")
        self.assertNotIn("deprecated", json.dumps(goals).lower())

    def test_code_literal_scan_records_calls_not_source(self):
        rows = audit.scan_code_text(
            'StoryGoalManager.main.OnGoalComplete("Goal_Disable_Gun"); // secret\n'
            'string x = "Unrelated";\n',
            "PrecursorGunStoryEvents",
            {"Goal_Disable_Gun"},
        )
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["kind"], "code-literal")
        self.assertIn("OnGoalComplete", rows[0]["field"])
        self.assertNotIn("secret", json.dumps(rows))

    def test_assembly_literal_counts(self):
        with tempfile.TemporaryDirectory() as td:
            dll = Path(td) / "Assembly-CSharp.dll"
            dll.write_bytes("Goal_Disable_Gun".encode("utf-16-le") + b"\0\0")
            self.assertEqual(
                audit.assembly_literal_counts(dll, {"Goal_Disable_Gun", "Nope"}),
                {"Goal_Disable_Gun": 1},
            )


class MainTests(unittest.TestCase):
    def test_main_with_fake_assetstudio(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            game = root / "Subnautica_Data"
            (game / "Managed").mkdir(parents=True)
            (game / "Managed/Assembly-CSharp.dll").write_bytes(b"MZ")
            (game / "main.bundle").write_bytes(b"bundle")
            fake = root / "AssetStudioModCLI.dll"
            fake.write_bytes(b"fake")
            # Fake dotnet: a python script standing in for AssetStudio.
            script = root / "fake_dotnet.py"
            script.write_text(
                "import sys\n"
                "from pathlib import Path\n"
                "out = Path(sys.argv[sys.argv.index('-o') + 1])\n"
                "(out / 'PDAData @1.txt').write_text("
                "'MonoBehaviour Base\\n\\tstring key = \"Test_Radio1\"\\n')\n"
                "(out / 'GoalTrigger @2.txt').write_text("
                "'MonoBehaviour Base\\n\\tstring triggerGoal = \"RealGoal\"\\n')\n"
            )
            out = root / "audit.zip"
            code = audit.main(
                [
                    str(game),
                    "-o",
                    str(out),
                    "--assetstudio",
                    str(fake),
                    "--dotnet",
                    f"{__import__('sys').executable} {script}",
                ]
            )
            self.assertEqual(code, 0)
            with zipfile.ZipFile(out) as archive:
                report = json.loads(archive.read("audit.json"))
                summary = json.loads(archive.read("summary.json"))
            self.assertTrue(report["coverage"]["complete"])
            self.assertEqual(
                report["goals"]["Test_Radio1"]["verdict"], "definition-only"
            )
            self.assertEqual(
                report["goals"]["RealGoal"]["verdict"], "trigger-evidence"
            )
            self.assertEqual(summary["no_trigger_evidence"], ["Test_Radio1"])


if __name__ == "__main__":
    unittest.main()
