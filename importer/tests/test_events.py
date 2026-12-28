"""Authored parser fixtures contain no game content."""

import importlib.util, sys, unittest, tempfile, json
from pathlib import Path

TOOLS = Path(__file__).resolve().parents[2] / "tools"
sys.path.insert(0, str(TOOLS))
spec = importlib.util.spec_from_file_location(
    "extract_events", TOOLS / "extract_events.py"
)
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)


class EventsTests(unittest.TestCase):
    def test_array_keeps_nested_preconditions_in_their_record(self):
        text = '\tCompoundGoal[] goals\n\t\tArray Array\n\t\tint size = 2\n\t\t\t[0]\n\t\t\tCompoundGoal data\n\t\t\t\tstring key = "First"\n\t\t\t\tString[] preconditions\n\t\t\t\t\tArray Array\n\t\t\t\t\tint size = 1\n\t\t\t\t\t\t[0]\n\t\t\t\t\t\tstring data = "Before"\n\t\t\t[1]\n\t\t\tCompoundGoal data\n\t\t\t\tstring key = "Second"\n'
        records = m.blocks(text, "CompoundGoal")
        self.assertEqual(len(records), 2)
        self.assertIn("Before", records[0])
        self.assertNotIn("Before", records[1])
        self.assertEqual(m.field(records[1], "key"), "Second")

    def test_array_rejects_truncated_export(self):
        with self.assertRaisesRegex(ValueError, "Incomplete"):
            m.blocks(
                '\tItemGoal[] goals\n\t\tint size = 2\n\t\t\t[0]\n\t\t\tItemGoal data\n\t\t\t\tstring key = "One"',
                "ItemGoal",
            )

    def test_dialogue_localization_is_not_used_as_title(self):
        dialogue = "A long spoken line that repeats the message exactly"
        self.assertEqual(m._concise_event_title("Call_Example_found2", [dialogue], dialogue), "Call Example found2")
        self.assertEqual(m._concise_event_title("RealLog", [None, "A concise heading"], dialogue), "A concise heading")

    def test_missing_required_array_is_error(self):
        with self.assertRaisesRegex(ValueError, "Missing"):
            m.blocks("MonoScript descriptor", "BiomeGoal")

    def test_timing_tags_removed_without_losing_transcript_lines(self):
        self.assertEqual(m.clean("Alpha<delay=42>\nBeta<duration=300>"), "Alpha\nBeta")

    def test_field_decodes_escaped_quotes(self):
        self.assertEqual(m.field('\tstring key = "A\\"B"', "key"), 'A"B')

    def test_numeric_field_requires_correct_kind(self):
        self.assertEqual(m.field(" float delay = 2.5", "delay", "float"), 2.5)
        with self.assertRaises(ValueError):
            m.field('string delay = "2"', "delay", "float")

    def test_runtime_facts_follow_game_constants(self):
        before = "private const float delayBeforeSwap = 27f;\n timeToStartCountdown = timeToStartWarning + num * 1200f;\n DamageSystem.RadiusDamage(2000f, position, 500f, type, obj);"
        after = before.replace("27f", "31f").replace("500f", "650f")
        self.assertIn(
            "private const float delayBeforeSwap = 31f;", m.runtime_facts(after)
        )
        self.assertTrue(any("650f" in v for v in m.runtime_facts(after)))
        self.assertNotEqual(m.runtime_facts(before), m.runtime_facts(after))

    def test_runtime_facts_exclude_debug_narrative_and_deduplicate(self):
        text = 'Debug.Log("Explosion happens soon");\nshipExplodeSound.StartEvent();\nshipExplodeSound.StartEvent();'
        self.assertEqual(m.runtime_facts(text), ["shipExplodeSound.StartEvent();"])

    def test_runtime_facts_keep_actual_radio_completion_expression(self):
        self.assertEqual(
            m.runtime_facts(' OnGoalComplete("OnPlay" + entryData.key);'),
            ['OnGoalComplete("OnPlay" + entryData.key);'],
        )

    def test_extraction_links_radio_playback_custom_triggers_and_range_branches(self):
        def array(kind, records):
            return (
                "\t"
                + kind
                + "[] goals\n\t\tint size = "
                + str(len(records))
                + "\n"
                + "".join(
                    "\t\t\t[" + str(i) + "]\n\t\t\t" + kind + " data\n" + body
                    for i, body in enumerate(records)
                )
            )

        def goal(key, kind=3, delay=0):
            return f'\t\t\t\tstring key = "{key}"\n\t\t\t\tSInt32 goalType = {kind}\n\t\t\t\tfloat delay = {delay}\n'

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            dump = root / "dump"
            dump.mkdir()
            code = root / "code"
            code.mkdir()
            for filename, kind in [
                ("BiomeGoalData", "BiomeGoal"),
                ("ItemGoalData", "ItemGoal"),
                ("LocationGoalData", "LocationGoal"),
            ]:
                (dump / (filename + ".txt")).write_text(
                    array(kind, []), encoding="utf-8"
                )
            (dump / "OnGoalUnlockData.txt").write_text(
                array(
                    "OnGoalUnlock",
                    [
                        '\t\t\t\tstring goal = "RealLog"\n'
                        "\t\t\t\tUnlockSignalData[] signals\n"
                        "\t\t\t\t\t\t[0]\n"
                        "\t\t\t\t\t\tUnlockSignalData data\n"
                        "\t\t\t\t\t\t\tVector3 targetPosition\n"
                        "\t\t\t\t\t\t\t\tfloat x = 10\n"
                        "\t\t\t\t\t\t\t\tfloat y = -20\n"
                        "\t\t\t\t\t\t\t\tfloat z = 30\n"
                        '\t\t\t\t\t\t\tstring targetDescription = "Signal_Example"\n'
                    ],
                ),
                encoding="utf-8",
            )
            (dump / "CompoundGoalData.txt").write_text(
                array(
                    "CompoundGoal",
                    [
                        goal("RadioFinal", 1, 15)
                        + '\t\t\t\tstring data = "OnPlayRadioPrevious"\n',
                        goal("SelfDownload", 2, 5)
                        + '\t\t\t\tstring data = "SelfDownload"\n',
                        goal("AfterPlaceholder", 3, 0)
                        + '\t\t\t\tstring data = "Deprecated_Log"\n',
                    ],
                ),
                encoding="utf-8",
            )
            custom = "\tfloat x = 1\n\tfloat y = 2\n\tfloat z = 3\n\tfloat landingSiteRadius = 100\n"
            for field, key in [
                ("sunbeamDestroyEventInRange", "NearDestruction"),
                ("sunbeamDestroyEventOutOfRange", "FarDestruction"),
                ("sunbeamCancel", "RadioCancel"),
            ]:
                custom += (
                    "\tStoryGoal "
                    + field
                    + "\n"
                    + goal(key, 1 if field == "sunbeamCancel" else 0)
                )
            custom += array(
                "SunbeamGoal",
                [
                    goal("RadioPrevious", 1, 30)
                    + '\t\t\t\tstring trigger = "RadioStart"\n'
                ],
            )
            (dump / "StoryGoalCustomEventHandler.txt").write_text(
                custom, encoding="utf-8"
            )
            pda = root / "pda.txt"
            pda.write_text(
                "List`1 log\n\t\tint size = 7\n"
                '\t\t\t\tstring key = "Test_Radio1"\n'
                '\t\t\t\tstring key = "Test_Radio2"\n'
                '\t\t\t\tstring key = "Deprecated_Log"\n'
                '\t\t\t\tstring key = "RealLog"\n'
                '\t\t\t\tstring key = "Call_Test1"\n'
                '\t\t\t\tstring key = "Call_Test2"\n'
                '\t\t\t\tstring key = "Contest_Log"\n',
                encoding="utf-8",
            )
            # A serialized trigger dump already in the import references
            # one placeholder; a listener field naming the other does
            # not count as a reference.
            prefab = dump / "prefab-scan" / "precursorterminalwithteleporter"
            prefab.mkdir(parents=True)
            (prefab / "PrecursorTeleporterActivationTerminal @7.txt").write_text(
                "\tStoryGoal onUseGoal\n"
                '\t\tstring key = "Test_Radio1"\n'
                "\t\tSInt32 goalType = 0\n"
                "\t\tfloat delay = 0\n"
                "\tStoryGoal disableOnGoal\n"
                '\t\tstring key = "Test_Radio2"\n'
                "\tStoryGoal triggerIfTrue\n"
                '\t\tstring key = "Call_Test2"\n'
                "\tStoryGoal onUseGoal\n"
                '\t\tstring key = "RealLog"\n'
                "\t\tSInt32 goalType = 2\n"
                "\t\tfloat delay = 4\n"
                "\tStoryGoal onUseGoal\n"
                '\t\tstring key = ""\n'
                '\tstring customGoalText = "TutorialOnly"\n',
                encoding="utf-8",
            )
            # Listener-only fields on the disable-gun terminal do not
            # publish triggers; its denied/hint fields do.
            terminal = dump / "prefab-scan" / "precursor_gun_disablegunterminal"
            terminal.mkdir(parents=True)
            (terminal / "PrecursorDisableGunTerminal @8.txt").write_text(
                "\tStoryGoal onPlayerCuredGoal\n"
                '\t\tstring key = "CuredGoal"\n'
                "\tStoryGoal gunDeactivate\n"
                '\t\tstring key = "GunOffGoal"\n'
                "\tStoryGoal disableDeniedGoal\n"
                '\t\tstring key = "DeniedGoal"\n',
                encoding="utf-8",
            )
            language = root / "english.json"
            language.write_text(json.dumps({"RealLog": "First line\nSecond line", "Log_RealLog": "First line\nSecond line"}), encoding="utf-8")
            enum = root / "TechType.cs"
            enum.write_text("", encoding="utf-8")
            for name in ["CrashedShipExploder", "LeakingRadiation", "SeaEmperor"]:
                (code / (name + ".cs")).write_text("", encoding="utf-8")
            (code / "Story.StoryGoalManager.cs").write_text(
                'OnGoalComplete("OnPlay" + entryData.key);', encoding="utf-8"
            )
            (code / "StoryGoalCustomEventHandler.cs").write_text(
                "countdownActive = true; OnPlayRadioSunbeam4; if (!gunDisabled) sunbeamCancel.delay = sunbeamGoal.delay;",
                encoding="utf-8",
            )
            events = {
                e["id"]: e
                for e in m.extract(dump, pda, language, enum, code, root / "out")[
                    "events"
                ]
            }
            self.assertEqual(
                events["RadioPrevious"]["routes"][0]["required"], ["RadioStart"]
            )
            self.assertEqual(
                events["RadioPrevious"]["routes"][0]["guard"], "Alien weapon is active"
            )
            self.assertEqual(
                events["RadioCancel"]["routes"][0]["guard"], "Alien weapon is disabled"
            )
            self.assertEqual(
                events["RadioFinal"]["routes"][0]["required"], ["OnPlayRadioPrevious"]
            )
            self.assertEqual(
                events["OnPlayRadioFinal"]["routes"][0]["required"], ["RadioFinal"]
            )
            self.assertEqual(
                events["NearDestruction"]["routes"][0]["required"],
                ["SunbeamCheckPlayerRange"],
            )
            self.assertNotEqual(
                events["NearDestruction"]["routes"][0]["guard"],
                events["FarDestruction"]["routes"][0]["guard"],
            )
            # Referenced empty placeholders are published with
            # internal metadata only, no title suffix and no invented
            # route. Unreferenced ones, and ones
            # named only by a listener field, stay hidden. Normal
            # entries are unaffected.
            self.assertTrue(events["Test_Radio1"]["placeholder"])
            self.assertNotIn("(Placeholder)", events["Test_Radio1"]["title"])
            self.assertEqual(events["Test_Radio1"]["message"], "No message text.")
            self.assertIn(
                "PrecursorTeleporterActivationTerminal field onUseGoal",
                events["Test_Radio1"]["conditions"][0],
            )
            self.assertEqual(events["Test_Radio1"]["routes"][0]["required"], [])
            # The serialized goalType decides the effect: an
            # encyclopedia download is not a PDA log entry, and its
            # delay is kept. Tutorial custom-goal strings and
            # listener-only terminal fields publish nothing.
            self.assertIn("Add encyclopedia entry RealLog.", events["RealLog"]["effects"])
            self.assertNotIn("Add the PDA log entry RealLog.", events["RealLog"]["effects"])
            self.assertTrue(any("onUseGoal" in c for c in events["RealLog"]["conditions"]))
            self.assertEqual(events["RealLog"]["routes"][0]["delay_seconds"], 4.0)
            self.assertNotIn("TutorialOnly", events)
            self.assertEqual(
                events["RealLog"]["signals"],
                [{"name": "Signal_Example", "position": [10.0, -20.0, 30.0]}],
            )
            self.assertIn("Unlock signal: Signal_Example.", events["RealLog"]["effects"])
            self.assertNotIn("CuredGoal", events)
            self.assertNotIn("GunOffGoal", events)
            self.assertIn("DeniedGoal", events)
            self.assertNotIn("Test_Radio2", events)
            self.assertTrue(events["Deprecated_Log"]["placeholder"])
            self.assertEqual(
                events["AfterPlaceholder"]["routes"][0]["required"],
                ["Deprecated_Log"],
            )
            self.assertIn("RealLog", events)
            # Unset serialized StoryGoal fields (common on databoxes)
            # are not blank events.
            self.assertNotIn("", events)
            self.assertNotIn("placeholder", events["RealLog"])
            # Delimited test token: unreferenced empty Call_Test1 stays
            # hidden, a triggerIfTrue reference publishes Call_Test2
            # with placeholder metadata only, and Contest_Log is not a test token.
            self.assertNotIn("Call_Test1", events)
            self.assertTrue(events["Call_Test2"]["placeholder"])
            self.assertIn("Contest_Log", events)
            self.assertNotIn("placeholder", events["Contest_Log"])
            self.assertEqual(events["RealLog"]["title"], "Real Log")
            self.assertIn("Second line", events["RealLog"]["message"])
            # A compound goal preconditioning on itself is delayed
            # self-execution, not a self-loop connection.
            self.assertEqual(events["SelfDownload"]["routes"][0]["required"], [])
            self.assertIn(
                "Triggered directly", events["SelfDownload"]["routes"][0]["condition"]
            )
            self.assertNotIn(
                "Can satisfy a prerequisite for SelfDownload.",
                events["SelfDownload"]["effects"],
            )

    def test_shared_planning_dump_layout_is_resolved(self):
        # The main dump shared with planning uses assetName_pathID naming
        # and contains extra planning components; the PDA path handed in
        # by the importer (PDAData.txt) does not exist in that layout.
        def array(kind):
            return (
                "\t"
                + kind
                + "[] goals\n\t\tint size = 0\n"
                if kind != "OnGoalUnlock"
                else "\tOnGoalUnlock[] unlocks\n\t\tint size = 0\n"
            )

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            dump = root / "dump"
            dump.mkdir()
            code = root / "code"
            code.mkdir()
            for index, (name, kind) in enumerate(
                [
                    ("BiomeGoalData", "BiomeGoal"),
                    ("ItemGoalData", "ItemGoal"),
                    ("LocationGoalData", "LocationGoal"),
                    ("CompoundGoalData", "CompoundGoal"),
                    ("OnGoalUnlockData", "OnGoalUnlock"),
                ]
            ):
                (dump / f"{name} @{100 + index}.txt").write_text(
                    array(kind), encoding="utf-8"
                )
            custom = "".join(
                f"\tfloat {field} = 1\n"
                for field in ("x", "y", "z", "landingSiteRadius")
            )
            for field in (
                "sunbeamDestroyEventInRange",
                "sunbeamDestroyEventOutOfRange",
                "sunbeamCancel",
            ):
                custom += (
                    "\tStoryGoal "
                    + field
                    + '\n\t\t\tstring key = "'
                    + field
                    + '"\n\t\t\tSInt32 goalType = 0\n\t\t\tfloat delay = 0\n'
                )
            custom += "\tSunbeamGoal[] goals\n\t\tint size = 0\n"
            (dump / "StoryGoalCustomEventHandler @200.txt").write_text(
                custom, encoding="utf-8"
            )
            # Planning-only components sharing the dump must be ignored.
            (dump / "Player @300.txt").write_text("ignored", encoding="utf-8")
            (dump / "PDAData @400.txt").write_text(
                "List`1 log\n\t\tint size = 0\n", encoding="utf-8"
            )
            language = root / "english.json"
            language.write_text("{}", encoding="utf-8")
            enum = root / "TechType.cs"
            enum.write_text("", encoding="utf-8")
            for name in [
                "CrashedShipExploder",
                "LeakingRadiation",
                "SeaEmperor",
                "Story.StoryGoalManager",
                "StoryGoalCustomEventHandler",
            ]:
                (code / (name + ".cs")).write_text("", encoding="utf-8")
            result = m.extract(
                dump,
                dump / "PDAData.txt",
                language,
                enum,
                code,
                root / "out",
            )
            ids = {e["id"] for e in result["events"]}
            self.assertTrue(
                {
                    "sunbeamDestroyEventInRange",
                    "sunbeamDestroyEventOutOfRange",
                }
                <= ids
            )


if __name__ == "__main__":
    unittest.main()
