import json
import sys
import types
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
            [(r["key"], r["kind"]) for r in rows],
            [("Test_Radio1", "pda-definition")],
        )

    def test_encyclopedia_catalogue_is_not_a_pda_log_definition(self):
        rows = audit.parse_dump(
            dump(
                '\tList`1 log\n\t\tstring key = "Test_Radio1"\n'
                '\tList`1 encyclopedia\n\t\tstring key = "SomeEntry"\n'
            ),
            "PDAData",
            "main.unity.bundle",
        )
        self.assertEqual(
            {(r["key"], r["kind"]) for r in rows},
            {
                ("Test_Radio1", "pda-definition"),
                ("SomeEntry", "encyclopedia-definition"),
            },
        )
        self.assertEqual(
            audit.verdict({"encyclopedia-definition"}),
            "encyclopedia-catalogue-only",
        )

    def test_sunbeam_trigger_string_is_required_evidence(self):
        rows = audit.parse_dump(
            dump(
                "\tStoryGoal sunbeamGoal\n"
                '\t\tstring key = "RadioSunbeam4"\n'
                '\t\tstring trigger = "SunbeamTriggerGoal"\n'
            ),
            "StoryGoalCustomEventHandler",
            "scene.bundle",
        )
        self.assertIn(
            ("SunbeamTriggerGoal", "required"),
            {(r["key"], r["kind"]) for r in rows},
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
        self.assertIn(("RadioSunbeam1", "goal-table-definition"), kinds)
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

    def test_story_goal_direction_comes_from_parent_field(self):
        rows = audit.parse_dump(
            dump(
                "\tStoryGoal disableOnGoal\n"
                '\t\tstring key = "Goal_Disable_Gun"\n'
                "\tStoryGoal gunDeactivate\n"
                '\t\tstring key = "Goal_Disable_Gun"\n'
                "\tStoryGoal onUseGoal\n"
                '\t\tstring key = "Test_Radio1"\n'
                "\tStoryGoal data\n"
                '\t\tstring key = "UnlockGlassDome"\n'
            ),
            "PrecursorDisableGunTerminal",
            "gun.bundle",
        )
        by_field = {(r["key"], r["field"]): r["kind"] for r in rows}
        self.assertEqual(
            by_field[("Goal_Disable_Gun", "disableOnGoal.key")], "listener"
        )
        # On the terminal this field is only checked for
        # completion; the handler component triggers the goal.
        self.assertEqual(
            by_field[("Goal_Disable_Gun", "gunDeactivate.key")], "listener"
        )
        self.assertEqual(by_field[("Test_Radio1", "onUseGoal.key")], "trigger")
        self.assertEqual(
            by_field[("UnlockGlassDome", "data.key")], "unclassified"
        )
        # A serialized reference is not a definition.
        self.assertNotIn("definition", {r["kind"] for r in rows})

    def test_custom_goal_fields_are_unclassified_and_numeric_placeholder_ignored(self):
        rows = audit.parse_dump(
            dump(
                '\tstring customGoalText = "Break_Basalt"\n'
                '\tstring enterCustomGoalText = "Board_EscapePod_Loot"\n'
                '\tstring enterCustomGoalText = "1"\n'
                '\tstring customGoalOnEnter = "Enter_Seamoth"\n'
                '\tstring customGoal = "Find_BrainCoral"\n'
                '\tstring listenForGoal = "SomeGoal"\n'
            ),
            "BreakableResource",
            "prefab.bundle",
        )
        self.assertEqual(
            {(r["key"], r["kind"]) for r in rows},
            {
                # Tutorial GoalManager keys, not Story triggers.
                ("Break_Basalt", "unclassified"),
                ("Board_EscapePod_Loot", "unclassified"),
                ("Enter_Seamoth", "unclassified"),
                ("Find_BrainCoral", "unclassified"),
                ("SomeGoal", "listener"),
            },
        )

    def test_branching_outcomes_trigger_and_branch_test_listens(self):
        # Below Zero BranchingGoalData2 shape; the same field names are
        # used by the Subnautica branching table.
        rows = audit.parse_dump(
            dump(
                '\tstring trigger = "StartGoal"\n'
                '\tstring branchOnStoryGoal = "ChoiceGoal"\n'
                "\tStoryGoal triggerIfTrue\n"
                '\t\tstring key = "TrueGoal"\n'
                "\tStoryGoal triggerIfFalse\n"
                '\t\tstring key = "FalseGoal"\n'
            ),
            "BranchingGoalData2",
            "main.bundle",
        )
        self.assertEqual(
            {(r["key"], r["kind"]) for r in rows},
            {
                ("StartGoal", "required"),
                ("ChoiceGoal", "listener"),
                ("TrueGoal", "trigger"),
                ("FalseGoal", "trigger"),
            },
        )

    def test_ordered_data_and_explicit_on_fields_are_triggers(self):
        rows = audit.parse_dump(
            dump(
                '\tstring triggerGoalKeys = "StartGoal"\n'
                "\tStoryGoal data\n"
                '\t\tstring key = "OrderedGoal"\n'
            ),
            "OrderedDialogueData",
            "main.bundle",
        )
        rows += audit.parse_dump(
            dump(
                "\tStoryGoal triggerOnOpen\n"
                '\t\tstring key = "OpenGoal"\n'
                "\tStoryGoal triggerOnItemsReceived\n"
                '\t\tstring key = "ReceivedGoal"\n'
                "\tStoryGoal storyGoalOnOpen\n"
                '\t\tstring key = "KitGoal"\n'
                "\tStoryGoal data\n"
                '\t\tstring key = "GenericDataGoal"\n'
            ),
            "Terminal",
            "prefab.bundle",
        )
        self.assertEqual(
            {(r["key"], r["kind"]) for r in rows},
            {
                ("StartGoal", "required"),
                ("OrderedGoal", "trigger"),
                ("OpenGoal", "trigger"),
                ("ReceivedGoal", "trigger"),
                ("KitGoal", "trigger"),
                ("GenericDataGoal", "unclassified"),
            },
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
            {"key": "A", "kind": "pda-definition", "component": "PDAData",
             "field": "log.key", "source": "s"},
            {"key": "B", "kind": "listener", "component": "X",
             "field": "disableOnGoal", "source": "s"},
            {"key": "C", "kind": "trigger", "component": "Y",
             "field": "goal", "source": "s"},
        ]
        goals, summary = audit.build_report(rows, {"A": 2}, extra_keys=["D"])
        self.assertEqual(goals["A"]["verdict"], "pda-catalogue-only")
        self.assertIn("scanning", goals["A"]["notes"][0])
        self.assertEqual(goals["A"]["assembly_literal_count"], 2)
        self.assertEqual(goals["B"]["verdict"], "referenced-no-trigger")
        self.assertEqual(goals["C"]["verdict"], "trigger-evidence")
        self.assertEqual(goals["D"]["verdict"], "no-evidence")
        self.assertNotIn("deprecated", json.dumps(goals).lower())

    def test_onplay_and_summary_categories_are_separated(self):
        rows = [
            {"key": "Peeper", "kind": "pda-definition",
             "component": "PDAData", "field": "log.key", "source": "s"},
            {"key": "OnPlayRadioSunbeam1", "kind": "required",
             "component": "CompoundGoalData", "field": "preconditions",
             "source": "s"},
        ]
        goals, summary = audit.build_report(rows, {})
        payload = audit.summary_payload(
            goals,
            summary,
            {"complete": True},
            {"complete": False, "failed_types": ["AnalysisTech"]},
        )
        self.assertEqual(payload["pda_catalogue_only"], ["Peeper"])
        self.assertEqual(
            payload["referenced_no_trigger"], ["OnPlayRadioSunbeam1"]
        )
        self.assertTrue(payload["provisional"])
        self.assertIn(
            "playback", goals["OnPlayRadioSunbeam1"]["notes"][0]
        )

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
            dll.write_bytes(
                "Goal_Disable_Gun".encode("utf-16-le")
                + b"\0\0"
                + "Goal_Disable_Gun2".encode("utf-16-le")
                + b"\0\0"
            )
            self.assertEqual(
                audit.assembly_literal_counts(dll, {"Goal_Disable_Gun", "Nope"}),
                {"Goal_Disable_Gun": 1},
            )


class CommandPartsTests(unittest.TestCase):
    def test_windows_paths_keep_backslashes(self):
        # Regression: POSIX shlex.split stripped every separator from
        # the fake-dotnet command on Windows CI, so neither helper ran.
        command = (
            r"C:\hostedtoolcache\windows\Python\python.exe"
            r" C:\Users\runneradmin\fake_dotnet.py"
        )
        self.assertEqual(
            audit.command_parts(command, windows=True),
            [
                r"C:\hostedtoolcache\windows\Python\python.exe",
                r"C:\Users\runneradmin\fake_dotnet.py",
            ],
        )

    def test_windows_quoted_paths_with_spaces(self):
        command = r'"C:\Program Files\dotnet\dotnet.exe" --flag'
        self.assertEqual(
            audit.command_parts(command, windows=True),
            [r"C:\Program Files\dotnet\dotnet.exe", "--flag"],
        )

    def test_existing_executable_path_with_spaces_is_whole(self):
        with tempfile.TemporaryDirectory() as td:
            exe = Path(td) / "my tools" / "dotnet.exe"
            exe.parent.mkdir()
            exe.write_bytes(b"fake")
            self.assertEqual(
                audit.command_parts(str(exe), windows=True), [str(exe)]
            )
            self.assertEqual(
                audit.command_parts(str(exe), windows=False), [str(exe)]
            )

    def test_posix_and_sequence_commands(self):
        self.assertEqual(
            audit.command_parts("python3 'fake dotnet.py'", windows=False),
            ["python3", "fake dotnet.py"],
        )
        self.assertEqual(
            audit.command_parts(["dotnet", "--flag"]), ["dotnet", "--flag"]
        )
        self.assertEqual(audit.command_parts("dotnet"), ["dotnet"])


class DecompileTests(unittest.TestCase):
    def test_one_bad_type_does_not_lose_all_code_evidence(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            assembly = root / "Assembly-CSharp.dll"
            assembly.write_bytes(b"MZ")
            probe = root / "SchemaProbe.dll"
            probe.write_bytes(b"fake")
            script = root / "fake_dotnet.py"
            script.write_text(
                "import sys\n"
                "from pathlib import Path\n"
                "args = sys.argv[2:]\n"
                "if args[0] == '--decompile-types':\n"
                "    out = Path(args[3]); out.mkdir(parents=True, exist_ok=True)\n"
                "    (out / 'Story.StoryGoal.cs').write_text("
                "'OnGoalComplete(\"GoalA\");')\n"
                "    print('Could not find type AnalysisTech', file=sys.stderr)\n"
                "    raise SystemExit(1)\n"
                "name = args[2]\n"
                "if name == 'AnalysisTech':\n"
                "    print('Could not find type AnalysisTech', file=sys.stderr)\n"
                "    raise SystemExit(1)\n"
                "Path(args[3]).write_text('OnGoalComplete(\"GoalB\");')\n"
            )
            original = audit.CODE_TYPES
            audit.CODE_TYPES = ["Story.StoryGoal", "AnalysisTech", "OtherType"]
            try:
                rows, coverage = audit.decompile_evidence(
                    assembly,
                    probe,
                    f"{__import__('sys').executable} {script}",
                    root,
                    {"GoalA", "GoalB"},
                )
            finally:
                audit.CODE_TYPES = original
            self.assertEqual({r["key"] for r in rows}, {"GoalA", "GoalB"})
            self.assertEqual(
                coverage["decompiled_types"], ["OtherType", "Story.StoryGoal"]
            )
            self.assertEqual(coverage["failed_types"], ["AnalysisTech"])
            self.assertFalse(coverage["complete"])


class GoalFieldTypeTests(unittest.TestCase):
    def test_nested_goal_types_use_full_names(self):
        fake = types.SimpleNamespace(
            dotnet_names=lambda path: {
                "types": [
                    {"namespace": "", "name": "Entry",
                     "full_name": "Ns.OuterA+Entry", "fields": ["goal"]},
                    {"namespace": "", "name": "Entry",
                     "full_name": "Ns.OuterB+Entry", "fields": ["storyGoal"]},
                    {"namespace": "Ns", "name": "Plain",
                     "full_name": "Ns.Plain", "fields": ["unrelated"]},
                ]
            }
        )
        original = sys.modules.get("atlas_inventory")
        sys.modules["atlas_inventory"] = fake
        try:
            self.assertEqual(
                audit.goal_field_types("Assembly-CSharp.dll"),
                ["Ns.OuterA+Entry", "Ns.OuterB+Entry"],
            )
        finally:
            if original is None:
                del sys.modules["atlas_inventory"]
            else:
                sys.modules["atlas_inventory"] = original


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
                report["goals"]["Test_Radio1"]["verdict"],
                "pda-catalogue-only",
            )
            self.assertEqual(summary["pda_catalogue_only"], ["Test_Radio1"])
            self.assertTrue(summary["provisional"])
            self.assertEqual(
                report["goals"]["RealGoal"]["verdict"], "trigger-evidence"
            )
            self.assertEqual(summary["no_trigger_evidence"], ["Test_Radio1"])


if __name__ == "__main__":
    unittest.main()
