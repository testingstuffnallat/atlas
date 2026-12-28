"""Synthetic console-command evidence; no copied game definitions."""

import json
import struct
import tempfile
import unittest
from pathlib import Path

from extract_commands import (
    create_prefab_values,
    extract,
    key_domains,
    language_value_domains,
    prefab_array_pointers,
    prefab_file_values,
    recipe_tech_types,
    resolve_prefab_names,
    teleport_tables,
)


class CommandExtractionTests(unittest.TestCase):
    def run_extract(self, evidence, teleport=None, domains=None):
        # Current SchemaProbe evidence always carries registrations and
        # enum member lists; synthetic cases only spell them out when
        # they are the point of the test.
        evidence = {
            "registrations": [],
            "enums": {"Example.Mode": ["Off", "On"]},
            "enum_values": {},
            "field_initializers": [],
            **evidence,
        }
        for handler in evidence.get("handlers") or []:
            handler.setdefault("callees", [])
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "evidence.json"
            output = root / "commands.json"
            source.write_text(json.dumps(evidence), encoding="utf-8")
            return extract(source, output, teleport, None, domains)

    def test_parameters_and_types_from_handler_body(self):
        result = self.run_extract(
            {
                "handlers": [
                    {
                        "command": "give",
                        "type": "ExampleCommands",
                        "method": "OnConsoleCommand_give",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_give(NotificationCenter.Notification n) { "
                            "string techType = (string)n.data[0]; "
                            "int count = 1; "
                            "if (n.data.Count > 1) { int.TryParse((string)n.data[1], out count); } "
                            "float scale; float.TryParse((string)n.data[2], out scale); }"
                        ),
                    },
                    {
                        "command": "warp",
                        "type": "ExampleCommands",
                        "method": "OnConsoleCommand_warp",
                        "parameters": [],
                        "source": (
                            "OnConsoleCommand_warp(NotificationCenter.Notification n) { "
                            "TechType tech; Enum.TryParse<TechType>((string)n.data[0], out tech); "
                            "bool.TryParse((string)n.data[1], out var enabled); }"
                        ),
                    },
                ],
                "registrations": [
                    {"command": "registered", "type": "Example", "method": "Awake"}
                ],
                "failures": [],
            }
        )
        by_name = {c["name"]: c for c in result["commands"]}
        self.assertEqual(
            [(p["name"], p["type"], p["optional"]) for p in by_name["give"]["parameters"]],
            [
                ("Tech Type", "Text", False),
                ("Arg2", "Integer", True),
                # Read with no count guard: omitting it throws, so
                # the evidence proves it required, not optional.
                ("Arg3", "Number", False),
            ],
        )
        self.assertEqual(
            [p["type"] for p in by_name["warp"]["parameters"]],
            ["TechType", "Boolean"],
        )
        self.assertEqual(by_name["registered"]["parameters"], [])
        self.assertIn("<Tech Type: Text>", by_name["give"]["usage"])

    def test_alias_parser_helper_and_usage_string(self):
        # The shapes real handlers use: a local alias of the argument
        # table, a parser helper taking (notification, index), and an
        # authored usage string naming the parameters.
        result = self.run_extract(
            {
                "handlers": [
                    {
                        "command": "ency",
                        "type": "ExampleCommands",
                        "method": "OnConsoleCommand_ency",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_ency(NotificationCenter.Notification n) { "
                            "Hashtable data = n.data; "
                            "if (data != null && data.Count > 0) { "
                            "string text = (string)data[0]; "
                            "bool verbose = data.Count > 1 && "
                            "string.Equals((string)data[1], \"verbose\"); } "
                            "else { ErrorMessage.AddDebug(\"Usage: ency id/all [verbose]\"); } }"
                        ),
                    },
                    {
                        "command": "speed",
                        "type": "ExampleCommands",
                        "method": "OnConsoleCommand_speed",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_speed(NotificationCenter.Notification n) { "
                            "if (DevConsole.ParseFloat(n, 0, out var value)) { Apply(value); } "
                            "else { ErrorMessage.AddDebug(\"Must specify speed.\"); } }"
                        ),
                    },
                    {
                        "command": "damage",
                        "type": "ExampleCommands",
                        "method": "OnConsoleCommand_damage",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_damage(NotificationCenter.Notification n) { "
                            "DevConsole.ParseFloat(n, 0, out DamageSystem.multiplier, 1f); }"
                        ),
                    },
                ],
                "registrations": [],
                "failures": [],
            }
        )
        by_name = {c["name"]: c for c in result["commands"]}
        self.assertEqual(
            [(p["name"], p["type"], p["optional"]) for p in by_name["ency"]["parameters"]],
            [("Id/All", "Text", False), ("Verbose", "Text", True)],
        )
        self.assertEqual(
            [(p["type"], p["optional"]) for p in by_name["speed"]["parameters"]],
            [("Number", False)],
        )
        # An explicit parser default proves the parameter optional.
        self.assertEqual(
            [(p["name"], p["type"], p["optional"]) for p in by_name["damage"]["parameters"]],
            [("Multiplier", "Number", True)],
        )

    def test_helper_sources_flags_and_enum_conversion(self):
        # A handler that only forwards the notification: parameters
        # live in the helper sources SchemaProbe followed into.
        result = self.run_extract(
            {
                "handlers": [
                    {
                        "command": "spawn",
                        "type": "ExampleCommands",
                        "method": "OnConsoleCommand_spawn",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": "OnConsoleCommand_spawn(NotificationCenter.Notification n) { StartCoroutine(SpawnAsync(n)); }",
                        "sources": [
                            {
                                "type": "ExampleCommands",
                                "method": "OnConsoleCommand_spawn",
                                "source": "OnConsoleCommand_spawn(NotificationCenter.Notification n) { if (n.data.Count > 0) { StartCoroutine(SpawnAsync(n)); } }",
                            },
                            {
                                "type": "ExampleCommands",
                                "method": "SpawnAsync",
                                "source": (
                                    "SpawnAsync(NotificationCenter.Notification n) { "
                                    "string text = (string)n.data[0]; "
                                    "if (Utils.TryParseEnum<TechType>(text, ref techType)) { "
                                    "int count = 1; "
                                    "if (n.data.Count > 1) { int.TryParse((string)n.data[1], out count); } "
                                    "float maxDist = float.Parse((string)n.data[2]); } }"
                                ),
                            },
                        ],
                    },
                    {
                        "command": "tour",
                        "type": "ExampleCommands",
                        "method": "OnConsoleCommand_tour",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_tour(NotificationCenter.Notification n) { "
                            "string text = TryGetNotificationString(n, 0); "
                            "int runs = TryGetNotificationInt(n, 1); "
                            "bool heap = TryFindNotificationFlag(n, \"heap\"); }"
                        ),
                    },
                ],
                "registrations": [
                    {"command": "Spawn", "type": "Example", "method": "Awake"}
                ],
                "failures": [],
            }
        )
        by_name = {c["name"]: c for c in result["commands"]}
        # Registration spelling wins over handler spelling.
        self.assertNotIn("spawn", by_name)
        self.assertEqual(
            [(p["type"], p["optional"]) for p in by_name["Spawn"]["parameters"]],
            [("TechType", False), ("Integer", True), ("Number", False)],
        )
        self.assertEqual(
            [(p["name"], p["type"], p["optional"]) for p in by_name["tour"]["parameters"]],
            [
                ("Arg1", "Text", True),
                ("Arg2", "Integer", True),
                ("heap", "Flag", True),
            ],
        )


    def test_typed_signature_parameters(self):
        result = self.run_extract(
            {
                "handlers": [
                    {
                        "command": "speed",
                        "type": "Example",
                        "method": "OnConsoleCommand_speed",
                        "parameters": [
                            {"name": "multiplier", "type": "System.Single"},
                            {"name": "count", "type": "System.Int32", "optional": True},
                        ],
                        "source": "OnConsoleCommand_speed(float multiplier, int count) { }",
                    }
                ]
            }
        )
        self.assertEqual(
            [(p["type"], p["optional"]) for p in result["commands"][0]["parameters"]],
            [("Number", False), ("Integer", True)],
        )

    def test_literal_values_and_unreachable_commands(self):
        result = self.run_extract(
            {
                "handlers": [
                    {
                        "command": "dummy",
                        "type": "Example",
                        "method": "OnConsoleCommand_dummy",
                        "via": "handler",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_dummy(NotificationCenter.Notification n) { "
                            "switch ((string)n.data[0]) { "
                            'case "rot": Rotate(); break; '
                            'case "move": { Move(); break; } '
                            'case "clone": Clone(); break; } }"'
                        ),
                    },
                    {
                        "command": "unlock",
                        "type": "Example",
                        "method": "OnConsoleCommand_unlock",
                        "via": "handler",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_unlock(NotificationCenter.Notification n) { "
                            "string text = (string)n.data[0]; "
                            'if (text == "all") { UnlockAll(); } '
                            "else if (Utils.TryParseEnum<TechType>(text, ref techType)) { } }"
                        ),
                    },
                    {
                        "command": "magic",
                        "type": "Example",
                        "method": "OnConsoleCommand_magic",
                        "via": "handler",
                        "parameters": [],
                        "source": "OnConsoleCommand_magic() { }",
                    },
                ],
                "registrations": [
                    {"command": "dummy", "type": "Example", "method": "Awake"},
                    {"command": "unlock", "type": "Example", "method": "Awake"},
                    {"command": "fov", "type": "Example", "method": "Awake"},
                ],
                "failures": [],
            }
        )
        by_name = {c["name"]: c for c in result["commands"]}
        self.assertEqual(
            by_name["dummy"]["parameters"][0]["values"], ["rot", "move", "clone"]
        )
        self.assertEqual(by_name["unlock"]["parameters"][0]["values"], ["all"])
        self.assertEqual(by_name["unlock"]["parameters"][0]["type"], "TechType")
        self.assertNotIn("unavailable", by_name["dummy"])
        # A handler nobody registers and a registration with no
        # handler are both unreachable when typed.
        self.assertEqual(by_name["magic"]["unavailable"], "not-registered")
        self.assertEqual(by_name["fov"]["unavailable"], "no-handler")

    def test_ranges_enum_domains_and_teleport_values(self):
        result = self.run_extract(
            {
                "handlers": [
                    {
                        "command": "speed",
                        "type": "Example",
                        "method": "OnConsoleCommand_speed",
                        "via": "handler",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_speed(NotificationCenter.Notification n) { "
                            "if (DevConsole.ParseFloat(n, 0, out var value)) { "
                            "value = Mathf.Clamp(value, 0f, 10f); } }"
                        ),
                    },
                    {
                        "command": "warp",
                        "type": "Example",
                        "method": "OnConsoleCommand_warp",
                        "via": "handler",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_warp(NotificationCenter.Notification n) { "
                            "DevConsole.ParseFloat(n, 0, out var x); "
                            "DevConsole.ParseFloat(n, 1, out var y); }"
                        ),
                    },
                    {
                        "command": "goal",
                        "type": "Story.ExampleManager",
                        "method": "OnConsoleCommand_goal",
                        "via": "handler",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_goal(NotificationCenter.Notification n) { "
                            "string obj = (string)n.data[0]; "
                            "Utils.TryParseEnum<GoalType>(obj, ref goalType); }"
                        ),
                    },
                    {
                        "command": "biome",
                        "type": "BiomeConsoleCommand",
                        "method": "OnConsoleCommand_biome",
                        "via": "handler",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_biome(NotificationCenter.Notification n) { "
                            "string keyString = (string)n.data[0]; "
                            "var place = data.locations.FirstOrDefault("
                            "(TeleportPosition p) => string.Equals(p.name, keyString)); }"
                        ),
                    },
                    {
                        "command": "goto",
                        "type": "GotoConsoleCommand",
                        "method": "OnConsoleCommand_goto",
                        "via": "handler",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_goto(NotificationCenter.Notification n) { "
                            "string key = (string)n.data[0]; "
                            "var place = data.locations.FirstOrDefault("
                            "(TeleportPosition p) => string.Equals(p.name, key)); }"
                        ),
                    },
                    {
                        "command": "gotofast",
                        "type": "GotoConsoleCommand",
                        "method": "OnConsoleCommand_gotofast",
                        "via": "handler",
                        "parameters": [
                            {"name": "n", "type": "NotificationCenter.Notification"}
                        ],
                        "source": (
                            "OnConsoleCommand_gotofast(NotificationCenter.Notification n) { "
                            "string key = (string)n.data[0]; "
                            "var place = data.locations.FirstOrDefault("
                            "(TeleportPosition p) => string.Equals(p.name, key)); }"
                        ),
                    },
                ],
                "registrations": [
                    {"command": name, "type": "Example", "method": "Awake"}
                    for name in ["speed", "warp", "goal", "biome", "goto", "gotofast"]
                ],
                "enums": {
                    "GoalType": ["Gather", "Craft"],
                    "Story.GoalType": ["PDA", "Radio", "Encyclopedia", "Story"],
                },
                "failures": [],
            },
            teleport={
                "BiomeCommandData": ["safe", "kelp"],
                "GotoCommandData": ["genroom", "aurora"],
            },
        )
        by_name = {c["name"]: c for c in result["commands"]}
        self.assertEqual(by_name["speed"]["parameters"][0]["range"], [0, 10])
        # No clamp in the handler means no proven range is shown.
        self.assertNotIn("range", by_name["warp"]["parameters"][0])
        # The handler's namespace enum wins over the global namesake.
        self.assertEqual(by_name["goal"]["parameters"][0]["domain"], "Story.GoalType")
        self.assertEqual(
            result["value_domains"]["Story.GoalType"],
            ["PDA", "Radio", "Encyclopedia", "Story"],
        )
        # Biome and goto keep their separate location tables;
        # gotofast shares the goto handler's table.
        self.assertEqual(
            by_name["biome"]["parameters"][0]["values"], ["safe", "kelp"]
        )
        self.assertEqual(
            by_name["goto"]["parameters"][0]["values"], ["genroom", "aurora"]
        )
        self.assertEqual(
            by_name["gotofast"]["parameters"][0]["values"],
            ["genroom", "aurora"],
        )
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            dump = root / "BiomeCommandData @1.txt"
            dump.write_text(
                'string m_Name = "BiomeCommandData"\nlocations\n'
                'string name = "safe"\nVector3 position\n'
                'string name = "kelp"\nVector3 position\n',
                encoding="utf-8",
            )
            # ScriptableObject assets dump as raw .dat: MonoBehaviour
            # header, m_Name, then name/Vector3 location pairs.
            def aligned(text):
                raw = text.encode()
                return struct.pack("<i", len(raw)) + raw + b"\0" * (-len(raw) % 4)

            raw = b"\0" * 28 + aligned("GotoCommandData")
            raw += struct.pack("<i", 2)
            for value in ("genroom", "aurora"):
                raw += aligned(value) + struct.pack("<3f", 1.0, 2.0, 3.0)
            (root / "GotoCommandData @2.dat").write_bytes(raw)
            # An unrelated .dat in the same export never matches.
            (root / "Other @3.dat").write_bytes(b"\0" * 64)
            self.assertEqual(
                teleport_tables([root]),
                {
                    "BiomeCommandData": ["safe", "kelp"],
                    "GotoCommandData": ["genroom", "aurora"],
                },
            )

    def test_locations_handler_without_table_fails_loudly(self):
        # Publishing biome/goto with no accepted values is the
        # silent failure this guards; the import must fail instead.
        evidence = {
            "handlers": [
                {
                    "command": "biome",
                    "type": "BiomeConsoleCommand",
                    "method": "OnConsoleCommand_biome",
                    "via": "handler",
                    "parameters": [
                        {"name": "n", "type": "NotificationCenter.Notification"}
                    ],
                    "source": (
                        "OnConsoleCommand_biome(NotificationCenter.Notification n) { "
                        "string keyString = (string)n.data[0]; "
                        "var place = data.locations.FirstOrDefault("
                        "(TeleportPosition p) => string.Equals(p.name, keyString)); }"
                    ),
                }
            ],
            "registrations": [
                {"command": "biome", "type": "Example", "method": "Awake"}
            ],
            "failures": [],
        }
        with self.assertRaisesRegex(ValueError, "locations table"):
            self.run_extract(evidence)
        with self.assertRaisesRegex(ValueError, "locations table"):
            self.run_extract(
                evidence, teleport={"GotoCommandData": ["genroom"], "OtherCommandData": ["x"]}
            )

    def test_key_domain_values_from_serialized_tables(self):
        # Detection is by the table API a handler calls, never by
        # command name; values come from the import's own dumps.
        def handler(command, source):
            return {
                "command": command,
                "type": "ExampleCommands",
                "method": f"OnConsoleCommand_{command}",
                "via": "handler",
                "parameters": [
                    {"name": "n", "type": "NotificationCenter.Notification"}
                ],
                "source": source,
            }

        evidence = {
            "handlers": [
                handler(
                    "ency",
                    "OnConsoleCommand_ency(NotificationCenter.Notification n) { "
                    "string text = (string)n.data[0]; "
                    'if (string.Equals(text, "all")) { PDAEncyclopedia.AddAllEntries(false); } '
                    "else if (PDAEncyclopedia.HasEntryData(text)) { "
                    "PDAEncyclopedia.Add(text, verbose: true); } }",
                ),
                handler(
                    "pdalog",
                    "OnConsoleCommand_pdalog(NotificationCenter.Notification n) { "
                    "string text = (string)n.data[0]; PDALog.Add(text); }",
                ),
                handler(
                    "goal",
                    "OnConsoleCommand_goal(NotificationCenter.Notification n) { "
                    "string val = (string)n.data[0]; string key = (string)n.data[1]; "
                    "if (Utils.TryParseEnum<GoalType>(val, out var result)) { "
                    "StoryGoal.Execute(key, result); } }",
                ),
                handler(
                    "ongoal",
                    "OnConsoleCommand_ongoal(NotificationCenter.Notification n) { "
                    "string text = (string)n.data[0]; NotifyGoalComplete(text); }",
                ),
                handler(
                    "language",
                    "OnConsoleCommand_language(NotificationCenter.Notification n) { "
                    "string text = (string)n.data[0]; SetCurrentLanguage(text); }",
                ),
                handler(
                    "phototour",
                    "OnConsoleCommand_phototour(NotificationCenter.Notification n) { "
                    "StartPhototour(n); }",
                ),
            ],
            "registrations": [
                {"command": name, "type": "Example", "method": "Awake"}
                for name in ["ency", "pdalog", "goal", "ongoal", "language", "phototour"]
            ],
            "enums": {"GoalType": ["PDA", "Radio"]},
            "failures": [],
        }
        # The phototour helper source proves parameter 0.
        evidence["handlers"][-1]["sources"] = [
            {
                "type": "ExampleCommands",
                "method": "StartPhototour",
                "source": (
                    "StartPhototour(NotificationCenter.Notification n) { "
                    "string text = (string)n.data[0]; "
                    'string path = text + ".tour"; }'
                ),
            }
        ]
        domains = {
            "PDAEncyclopedia": ["CuteFish", "Airsack"],
            "PDALog": ["Goal_Intro1"],
            "StoryGoal": ["Goal_Intro1", "OnPlayRadioX"],
            "OnGoalUnlock": ["OnPlayRadioX"],
            "Language": ["English", "French"],
            "PhotoTour": ["allbiomes", "gun"],
        }
        result = self.run_extract(evidence, domains=domains)
        by_name = {c["name"]: c for c in result["commands"]}
        self.assertEqual(
            by_name["ency"]["parameters"][0]["domain"], "PDAEncyclopedia"
        )
        self.assertEqual(by_name["ency"]["parameters"][0]["values"], ["all"])
        self.assertEqual(by_name["pdalog"]["parameters"][0]["domain"], "PDALog")
        self.assertEqual(by_name["goal"]["parameters"][0]["domain"], "GoalType")
        self.assertEqual(by_name["goal"]["parameters"][1]["domain"], "StoryGoal")
        self.assertEqual(
            by_name["ongoal"]["parameters"][0]["domain"], "OnGoalUnlock"
        )
        self.assertEqual(
            by_name["language"]["parameters"][0]["domain"], "Language"
        )
        self.assertEqual(
            by_name["phototour"]["parameters"][0]["domain"], "PhotoTour"
        )
        for name, values in domains.items():
            self.assertEqual(result["value_domains"][name], values)
        # A key-domain handler whose table exported no keys fails
        # loudly instead of publishing no accepted values.
        with self.assertRaisesRegex(ValueError, "PDAEncyclopedia table"):
            self.run_extract(evidence, domains={"PDALog": ["Goal_Intro1"]})

    def test_key_domains_read_dumps_language_and_tours(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            dumps = root / "planning"
            dumps.mkdir()
            (dumps / "PDAData @1.txt").write_text(
                "MonoBehaviour Base\n"
                "\tList`1 log\n\t\tint size = 1\n"
                '\t\t\t\tstring key = "Goal_Intro1"\n'
                "\tList`1 encyclopedia\n\t\tint size = 2\n"
                '\t\t\t\tstring key = "CuteFish"\n'
                '\t\t\t\tstring key = "Airsack"\n'
                "\tList`1 scanner\n\t\tint size = 0\n",
                encoding="utf-8",
            )
            (dumps / "OnGoalUnlockData @2.txt").write_text(
                '\t\t\t\tstring goal = "OnPlayRadioX"\n', encoding="utf-8"
            )
            (dumps / "BiomeGoalData @3.txt").write_text(
                '\t\t\tstring key = "Goal_Biome1"\n', encoding="utf-8"
            )
            (dumps / "Terminal @4.txt").write_text(
                "\tStoryGoal storyGoal\n"
                '\t\tstring key = "Goal_Terminal1"\n'
                "\t\tSInt32 goalType = 0\n",
                encoding="utf-8",
            )
            language = root / "LanguageFiles"
            language.mkdir()
            (language / "English.json").write_text("{}")
            (language / "French.json").write_text("{}")
            tours = root / "phototours"
            tours.mkdir()
            (tours / "gun.tour").write_text("")
            (tours / "allbiomes.tour").write_text("")
            domains = key_domains([dumps], language, tours)
        self.assertEqual(domains["PDAEncyclopedia"], ["CuteFish", "Airsack"])
        self.assertEqual(domains["PDALog"], ["Goal_Intro1"])
        self.assertEqual(domains["OnGoalUnlock"], ["OnPlayRadioX"])
        self.assertEqual(
            domains["StoryGoal"],
            [
                "Airsack",
                "CuteFish",
                "Goal_Biome1",
                "Goal_Intro1",
                "Goal_Terminal1",
                "OnPlayRadioX",
            ],
        )
        self.assertEqual(domains["Language"], ["English", "French"])
        self.assertEqual(domains["PhotoTour"], ["allbiomes", "gun"])

    def test_language_value_domains(self):
        domains = language_value_domains(
            {
                "Quartz": "Quartz",
                "Titanium": "Titanium",
                "Plain": "quartz",
                "Intro": "First line\nSecond line",
                "Delayed": "<delay=2>Wait for it",
                "Timed": "<duration=3>Shown briefly",
                "Empty": "",
                "Space": " ",
            },
            ["Quartz", "Titanium"],
        )
        # Timed entries only: newline or delay/duration tag.
        self.assertEqual(domains["SubtitleKey"], ["Delayed", "Intro", "Timed"])
        # Case-insensitive duplicates collapse; whitespace-only
        # values a console argument cannot carry are omitted.
        self.assertEqual(
            domains["TranslatedString"],
            [
                "<delay=2>Wait for it",
                "<duration=3>Shown briefly",
                "First line\nSecond line",
                "Quartz",
                "Titanium",
            ],
        )
        self.assertEqual(domains["TranslatedTechType"], ["Quartz", "Titanium"])

    def test_language_boolean_contains_and_numeric_switch_values(self):
        def handler(command, type_name, source):
            return {
                "command": command,
                "type": type_name,
                "method": f"OnConsoleCommand_{command}",
                "via": "handler",
                "parameters": [
                    {"name": "n", "type": "NotificationCenter.Notification"}
                ],
                "source": source,
            }

        evidence = {
            "handlers": [
                handler(
                    "subtitles",
                    "Subtitles",
                    "OnConsoleCommand_subtitles(NotificationCenter.Notification n) { "
                    "if (n.data.Count == 1) { Add((string)n.data[0]); } }",
                ),
                handler(
                    "techtype",
                    "ExampleCommands",
                    "OnConsoleCommand_techtype(NotificationCenter.Notification n) { "
                    "string text = (string)n.data[0]; "
                    "string[] keysFor = Language.main.GetKeysFor(text, StringComparison.OrdinalIgnoreCase); "
                    "for (int i = 0; i < keysFor.Length; i++) { "
                    "if (TechTypeExtensions.FromString(keysFor[i], out var techType, ignoreCase: true)) { } } }",
                ),
                handler(
                    "translationkey",
                    "Language",
                    "OnConsoleCommand_translationkey(NotificationCenter.Notification n) { "
                    "string text = (string)n.data[0]; "
                    "string[] keysFor = GetKeysFor(text, StringComparison.OrdinalIgnoreCase); }",
                ),
                handler(
                    "vranim",
                    "ExampleCommands",
                    "OnConsoleCommand_vranim(NotificationCenter.Notification n) { "
                    "bool enabled = bool.Parse((string)n.data[0]); }",
                ),
                handler(
                    "vfx",
                    "ExampleCommands",
                    "OnConsoleCommand_vfx(NotificationCenter.Notification n) { "
                    'bool flag = ((string)n.data[0]).Contains("cyclopssmoke"); '
                    "float value; if (float.TryParse((string)n.data[1], out value) && flag) { } }",
                ),
                handler(
                    "phototour",
                    "ExampleCommands",
                    "OnConsoleCommand_phototour(NotificationCenter.Notification n) { "
                    "string text = (string)n.data[0]; "
                    'if (!text.Contains(".tour")) { text += ".tour"; } }',
                ),
                handler(
                    "playerinfection",
                    "ExampleCommands",
                    "OnConsoleCommand_playerinfection(NotificationCenter.Notification n) { "
                    "string key = int.Parse((string)n.data[0]) switch { "
                    '1 => "Progress1", 2 => "Progress2", 3 => "Progress3", '
                    '4 => "Progress4", _ => "Progress5" }; }',
                ),
            ],
            "registrations": [
                {"command": name, "type": "Example", "method": "Awake"}
                for name in [
                    "subtitles", "techtype", "translationkey", "vranim",
                    "vfx", "phototour", "playerinfection",
                ]
            ],
            "failures": [],
        }
        domains = {
            "SubtitleKey": ["Intro"],
            "TranslatedTechType": ["Quartz"],
            "TranslatedString": ["Quartz", "Hello"],
            "PhotoTour": ["gun"],
        }
        result = self.run_extract(evidence, domains=domains)
        by_name = {c["name"]: c for c in result["commands"]}
        self.assertEqual(
            by_name["subtitles"]["parameters"][0]["domain"], "SubtitleKey"
        )
        self.assertEqual(
            by_name["techtype"]["parameters"][0]["domain"], "TranslatedTechType"
        )
        self.assertEqual(
            by_name["translationkey"]["parameters"][0]["domain"],
            "TranslatedString",
        )
        self.assertEqual(
            by_name["vranim"]["parameters"][0]["values"], ["true", "false"]
        )
        self.assertEqual(
            by_name["vfx"]["parameters"][0]["values"], ["cyclopssmoke"]
        )
        # The negated extension check is string rewriting, not a value.
        self.assertNotIn("values", by_name["phototour"]["parameters"][0])
        # Arms 1-4 plus the canonical default value 5.
        self.assertEqual(
            by_name["playerinfection"]["parameters"][0]["values"],
            ["1", "2", "3", "4", "5"],
        )
        # A language domain with no exported table fails loudly.
        with self.assertRaisesRegex(ValueError, "SubtitleKey table"):
            self.run_extract(evidence, domains={"PhotoTour": ["gun"]})

    def test_dictionary_and_language_index_values(self):
        evidence = {
            "handlers": [
                {
                    "command": "newsfeed",
                    "type": "NewsfeedPopup",
                    "method": "OnConsoleCommand_newsfeed",
                    "via": "handler",
                    "parameters": [
                        {"name": "n", "type": "NotificationCenter.Notification"}
                    ],
                    "source": (
                        "OnConsoleCommand_newsfeed(NotificationCenter.Notification n) { "
                        "string text2 = (string)n.data[0]; "
                        "string text3 = (string)n.data[1]; "
                        "int result; BackendPlatform val = BackendPlatform.PC; "
                        "if (int.TryParse(text2, out result) && "
                        "Enum.IsDefined(typeof(BackendPlatform), result)) { val = (BackendPlatform)result; } "
                        "else { foreach (KeyValuePair<BackendPlatform, string> platformBackendId in platformBackendIds) { "
                        "if (string.Equals(text2, platformBackendId.Value, StringComparison.OrdinalIgnoreCase)) { "
                        "val = platformBackendId.Key; break; } } } "
                        "string[] languages = Language.main.GetLanguages(); "
                        "int result3; string val2 = \"English\"; "
                        "if (int.TryParse(text3, out result3) && result3 >= 0 && result3 < languages.Length) { "
                        "val2 = languages[result3]; } else { "
                        "string[] array = languages; "
                        "foreach (string item in array) { "
                        "if (string.Equals(text3, item, StringComparison.OrdinalIgnoreCase)) { val2 = item; break; } } } }"
                    ),
                }
            ],
            "registrations": [
                {"command": "newsfeed", "type": "Example", "method": "Awake"}
            ],
            "enums": {"BackendPlatform": ["None", "Test", "PC"]},
            "enum_values": {"BackendPlatform": {"None": 0, "Test": 1, "PC": 2}},
            "field_initializers": [
                {
                    "type": "NewsfeedPopup",
                    "field": "platformBackendIds",
                    "source": (
                        "private static readonly Dictionary<BackendPlatform, string> "
                        "platformBackendIds = new Dictionary<BackendPlatform, string> "
                        '{ [BackendPlatform.None] = null, [BackendPlatform.Test] = "test", '
                        '[BackendPlatform.PC] = "pc" };'
                    ),
                }
            ],
            "failures": [],
        }
        result = self.run_extract(
            evidence, domains={"Language": ["English", "French"]}
        )
        parameters = result["commands"][0]["parameters"]
        # Names and indices are both accepted, so the type is Text.
        self.assertEqual(parameters[0]["type"], "Text")
        self.assertEqual(
            parameters[0]["values"], ["test", "pc", "0", "1", "2"]
        )
        self.assertEqual(parameters[1]["type"], "Text")
        self.assertEqual(parameters[1]["domain"], "Language")
        self.assertEqual(parameters[1]["values"], ["0", "1"])
        # A dictionary table with no recorded initializer fails loudly.
        evidence["field_initializers"] = []
        with self.assertRaisesRegex(ValueError, "platformBackendIds"):
            self.run_extract(evidence, domains={"Language": ["English"]})

    def test_guard_and_callee_clamp_ranges(self):
        def handler(command, source, callees=None):
            return {
                "command": command,
                "type": "ExampleCommands",
                "method": f"OnConsoleCommand_{command}",
                "via": "handler",
                "parameters": [
                    {"name": "n", "type": "NotificationCenter.Notification"}
                ],
                "source": source,
                "callees": callees or [],
            }

        evidence = {
            "handlers": [
                handler(
                    "cure",
                    "OnConsoleCommand_cure(NotificationCenter.Notification n) { "
                    "if (DevConsole.ParseFloat(n, 0, out var value) && value > 0f) { Apply(value); } "
                    'else { ErrorMessage.AddDebug("Usage: cure radius"); } }',
                ),
                handler(
                    "resize",
                    "OnConsoleCommand_resize(NotificationCenter.Notification n) { "
                    "int result; int result2; "
                    "if (int.TryParse((string)n.data[0], out result) && "
                    "int.TryParse((string)n.data[1], out result2) && "
                    "result >= 1 && result2 >= 1) { Apply(result, result2); } "
                    'else { ErrorMessage.AddDebug("Usage: resize width height"); } }',
                ),
                handler(
                    "targetframerate",
                    "OnConsoleCommand_targetframerate(NotificationCenter.Notification n) { "
                    "int frameRate = 60; "
                    "if (n.data.Count > 0) { frameRate = int.Parse((string)n.data[0]); } "
                    "GraphicsUtil.SetFrameRate(frameRate); }",
                    callees=[
                        {
                            "type": "GraphicsUtil",
                            "method": "SetFrameRate",
                            "parameters": [{"name": "frameRate", "type": "System.Int32"}],
                            "source": (
                                "SetFrameRate(int frameRate) { "
                                "Application.targetFrameRate = "
                                "Mathf.Clamp(frameRate, frameRateMin, frameRateMax); }"
                            ),
                        }
                    ],
                ),
                handler(
                    "notificationadd",
                    "OnConsoleCommand_notificationadd(NotificationCenter.Notification n) { "
                    "float value = 5f; "
                    "if (n.data.Count > 2) { float.TryParse((string)n.data[2], out value); } "
                    "string text = (string)n.data[1]; int result = 0; "
                    "NotificationManager.main.Add(result, text, value); }",
                    callees=[
                        {
                            "type": "NotificationManager",
                            "method": "Add",
                            "parameters": [
                                {"name": "group", "type": "Group"},
                                {"name": "key", "type": "System.String"},
                                {"name": "duration", "type": "System.Single"},
                            ],
                            "source": (
                                "Add(Group group, string key, float duration) { "
                                "float num = Mathf.Max(0.1f, duration); }"
                            ),
                        }
                    ],
                ),
                handler(
                    "debugmusic",
                    "OnConsoleCommand_debugmusic(NotificationCenter.Notification n) { "
                    "int result = int.Parse((string)n.data[0]); "
                    "debugMusic = result > 0; }",
                ),
                handler(
                    "talkinghead",
                    "OnConsoleCommand_talkinghead(NotificationCenter.Notification n) { "
                    "float result2 = 5f; "
                    "if (n.data.Count > 1 && float.TryParse((string)n.data[1], out result2) "
                    "&& result2 < 0f) { result2 = 5f; } "
                    'else { ErrorMessage.AddError("Usage: talkinghead actor [duration]"); } }',
                ),
                handler(
                    "setwpcage",
                    "OnConsoleCommand_setwpcage(NotificationCenter.Notification n) { "
                    "float value; float.TryParse((string)n.data[0], out value); "
                    "value = Mathf.Clamp01(value); "
                    'ErrorMessage.AddDebug("Setting creature age"); age = value; '
                    "if (age < 0f) { timeNextBreed = -1f; } }",
                ),
            ],
            "registrations": [
                {"command": name, "type": "Example", "method": "Awake"}
                for name in [
                    "cure", "resize", "targetframerate",
                    "notificationadd", "debugmusic", "talkinghead", "setwpcage",
                ]
            ],
            "field_initializers": [
                {
                    "type": "GraphicsUtil",
                    "field": "frameRateMin",
                    "source": "public static int frameRateMin = 30;",
                },
                {
                    "type": "GraphicsUtil",
                    "field": "frameRateMax",
                    "source": "public static int frameRateMax = 500;",
                },
            ],
            "failures": [],
        }
        result = self.run_extract(evidence)
        by_name = {c["name"]: c for c in result["commands"]}
        cure = by_name["cure"]["parameters"][0]
        self.assertEqual(cure["range"], [0, None])
        self.assertEqual(cure["range_exclusive"], [True, False])
        for parameter in by_name["resize"]["parameters"]:
            self.assertEqual(parameter["range"], [1, None])
            self.assertNotIn("range_exclusive", parameter)
        self.assertEqual(
            by_name["targetframerate"]["parameters"][0]["range"], [30, 500]
        )
        self.assertEqual(
            by_name["notificationadd"]["parameters"][2]["range"], [0.1, None]
        )
        # Behaviour-selecting comparisons prove no range.
        self.assertNotIn("range", by_name["debugmusic"]["parameters"][0])
        self.assertEqual(
            by_name["setwpcage"]["parameters"][0]["range"], [0, 1]
        )
        # A correction branch inverts: duration < 0 resets to the
        # default, so the effective bound is duration >= 0.
        self.assertEqual(
            by_name["talkinghead"]["parameters"][1]["range"], [0, None]
        )

    def test_enum_domain_filtering(self):
        def handler(command, source):
            return {
                "command": command,
                "type": "ExampleCommands",
                "method": f"OnConsoleCommand_{command}",
                "via": "handler",
                "parameters": [
                    {"name": "n", "type": "NotificationCenter.Notification"}
                ],
                "source": source,
            }

        evidence = {
            "handlers": [
                handler(
                    "item",
                    "OnConsoleCommand_item(NotificationCenter.Notification n) { "
                    "string text = (string)n.data[0]; "
                    "if (UWE.Utils.TryParseEnum<TechType>(text, out var result)) { "
                    "if (CraftData.IsAllowed(result)) { Give(result); } } }",
                ),
                handler(
                    "unlock",
                    "OnConsoleCommand_unlock(NotificationCenter.Notification n) { "
                    "string text = (string)n.data[0]; "
                    "if (UWE.Utils.TryParseEnum<TechType>(text, out var result) && "
                    "CraftData.IsAllowed(result) && KnownTech.Add(result, verbose: false)) { } }",
                ),
                handler(
                    "resourcesfor",
                    "OnConsoleCommand_resourcesfor(NotificationCenter.Notification n) { "
                    "if (UWE.Utils.TryParseEnum<TechType>((string)n.data[0], out var result)) { "
                    "var ingredients = TechData.GetIngredients(result); } }",
                ),
                handler(
                    "unlockallbuildables",
                    "OnConsoleCommand_unlockallbuildables(NotificationCenter.Notification n) { "
                    "foreach (TechType techType in sTechTypes) { "
                    "if (CraftData.IsAllowed(techType)) { KnownTech.Add(techType); } } }",
                ),
                handler(
                    "spawnperf",
                    "OnConsoleCommand_spawnperf(NotificationCenter.Notification n) { "
                    "string filter = (string)n.data[0]; "
                    "var list = PrefabDatabase.prefabFiles.ToList(); "
                    "foreach (var item in list) { string fname = item.Value; "
                    "if (fname.IndexOf(filter, StringComparison.OrdinalIgnoreCase) < 0) { continue; } } }",
                ),
            ],
            "registrations": [
                {"command": name, "type": "Example", "method": "Awake"}
                for name in [
                    "item", "unlock", "resourcesfor",
                    "unlockallbuildables", "spawnperf",
                ]
            ],
            "enums": {
                "TechType": ["None", "Quartz", "DevTestItem", "Titanium"]
            },
            "field_initializers": [
                {
                    "type": "CraftData",
                    "field": "blacklist",
                    "source": (
                        "private static readonly HashSet<TechType> blacklist = "
                        "new HashSet<TechType> { TechType.DevTestItem };"
                    ),
                }
            ],
            "failures": [],
        }
        domains = {
            "TechTypeWithRecipe": ["Titanium"],
            "PrefabFile": ["quartz.prefab", "titanium.prefab"],
        }
        result = self.run_extract(evidence, domains=domains)
        by_name = {c["name"]: c for c in result["commands"]}
        self.assertEqual(
            by_name["item"]["parameters"][0]["domain"], "TechTypeAllowed"
        )
        self.assertEqual(
            result["value_domains"]["TechTypeAllowed"],
            ["None", "Quartz", "Titanium"],
        )
        self.assertEqual(
            by_name["unlock"]["parameters"][0]["domain"],
            "TechTypeAllowedKnown",
        )
        self.assertEqual(
            result["value_domains"]["TechTypeAllowedKnown"],
            ["Quartz", "Titanium"],
        )
        self.assertEqual(
            by_name["resourcesfor"]["parameters"][0]["domain"],
            "TechTypeWithRecipe",
        )
        self.assertEqual(
            by_name["spawnperf"]["parameters"][0]["domain"], "PrefabFile"
        )
        # Filtering an iteration narrows no parameter.
        self.assertEqual(by_name["unlockallbuildables"]["parameters"], [])
        # Missing filter tables fail loudly, never unfiltered.
        evidence["field_initializers"] = []
        with self.assertRaisesRegex(ValueError, "blacklist"):
            self.run_extract(evidence, domains=domains)
        with self.assertRaisesRegex(ValueError, "recipe table"):
            self.run_extract(
                {**evidence, "field_initializers": [
                    {
                        "type": "CraftData",
                        "field": "blacklist",
                        "source": "blacklist = new HashSet<TechType> { TechType.DevTestItem };",
                    }
                ]},
                domains={"PrefabFile": ["quartz.prefab"]},
            )

    def test_allowed_filter_reads_exclusion_fields_from_callee(self):
        # Below Zero shape: IsAllowed checks an exclusion list and
        # a creative-mode list; the domain is accepted in every
        # mode, so both lists are excluded.
        evidence = {
            "handlers": [
                {
                    "command": "item",
                    "type": "ExampleCommands",
                    "method": "OnConsoleCommand_item",
                    "via": "handler",
                    "parameters": [
                        {"name": "n", "type": "NotificationCenter.Notification"}
                    ],
                    "source": (
                        "OnConsoleCommand_item(NotificationCenter.Notification n) { "
                        "string text = (string)n.data[0]; "
                        "if (UWE.Utils.TryParseEnum<TechType>(text, out var result) && "
                        "CraftData.IsAllowed(result)) { } }"
                    ),
                    "callees": [
                        {
                            "type": "CraftData",
                            "method": "IsAllowed",
                            "parameters": [
                                {"name": "techType", "type": "TechType"}
                            ],
                            "source": (
                                "IsAllowed(TechType techType) { "
                                "if (!exclusionList.Contains(techType)) { "
                                "return !creativeExclusionList.Contains(techType); } "
                                "return false; }"
                            ),
                        }
                    ],
                }
            ],
            "registrations": [
                {"command": "item", "type": "Example", "method": "Awake"}
            ],
            "enums": {
                "TechType": ["None", "Quartz", "DevTestItem", "StoryOnly"]
            },
            "field_initializers": [
                {
                    "type": "CraftData",
                    "field": "exclusionList",
                    "source": "exclusionList = new HashSet<TechType> { TechType.DevTestItem };",
                },
                {
                    "type": "CraftData",
                    "field": "creativeExclusionList",
                    "source": "creativeExclusionList = new HashSet<TechType> { TechType.StoryOnly };",
                },
            ],
            "failures": [],
        }
        result = self.run_extract(evidence)
        self.assertEqual(
            result["value_domains"]["TechTypeAllowed"], ["None", "Quartz"]
        )

    def test_recipe_and_prefab_file_tables(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            techdata = root / "TechData.txt"
            techdata.write_text(
                json.dumps(
                    {
                        "entries": [
                            {
                                "techType": 16,
                                "ingredients": [
                                    {"techType": 1, "amount": 2}
                                ],
                            },
                            {"techType": 1, "ingredients": []},
                            {
                                "techType": 2,
                                "ingredients": [
                                    {"techType": 0, "amount": 1}
                                ],
                            },
                        ]
                    }
                ),
                encoding="utf-8",
            )
            self.assertEqual(
                recipe_tech_types(
                    techdata, {"None": 0, "Quartz": 1, "ScrapMetal": 2, "Titanium": 16}
                ),
                ["Titanium"],
            )

            def binary_string(text):
                raw = text.encode()
                return bytes([len(raw)]) + raw

            prefabs = root / "prefabs.db"
            prefabs.write_bytes(
                struct.pack("<i", 3)
                + binary_string("id-1") + binary_string("Quartz.prefab")
                + binary_string("id-2") + binary_string("quartz.PREFAB")
                + binary_string("id-3") + binary_string("Titanium.prefab")
            )
            # Case-insensitive duplicates collapse to the first name.
            self.assertEqual(
                prefab_file_values(prefabs),
                ["Quartz.prefab", "Titanium.prefab"],
            )
            prefabs.write_bytes(struct.pack("<i", 1) + b"\x05ab")
            with self.assertRaisesRegex(ValueError, "prefabs.db"):
                prefab_file_values(prefabs)

    def test_create_prefab_resolution(self):
        dump = (
            "MonoBehaviour Base\n"
            "\tGameObject[] prefabList\n"
            "\t\tArray Array\n"
            "\t\tint size = 2\n"
            "\t\t\t[0]\n"
            "\t\t\tPPtr<GameObject> data\n"
            "\t\t\t\tint m_FileID = 11\n"
            "\t\t\t\tSInt64 m_PathID = 4072531645454271559\n"
            "\t\t\t[1]\n"
            "\t\t\tPPtr<GameObject> data\n"
            "\t\t\t\tint m_FileID = 0\n"
            "\t\t\t\tSInt64 m_PathID = 0\n"
        )
        pointers = prefab_array_pointers(dump, "prefabList")
        self.assertEqual(
            pointers, [(11, 4072531645454271559), (0, 0)]
        )
        references = {
            "CAB-essentials.sharedAssets": [f"CAB-{i}" for i in range(10)]
            + ["CAB-target"]
        }
        index = {
            "CAB-target": Path("drillablegold.bundle"),
            "CAB-essentials.sharedAssets": Path("essentials.bundle"),
        }

        def scene_loader(bundle):
            if bundle == Path("drillablegold.bundle"):
                return {
                    "CAB-target": {
                        "objects": {
                            "4072531645454271559": {
                                "kind": "GameObject",
                                "name": "DrillableGold",
                            }
                        }
                    }
                }
            return {"CAB-essentials.sharedAssets": {"objects": {}}}

        self.assertEqual(
            resolve_prefab_names(
                pointers,
                "CAB-essentials.sharedAssets",
                references,
                index,
                scene_loader,
            ),
            ["DrillableGold"],
        )
        # Unresolvable pointers fail loudly, never silently empty.
        with self.assertRaisesRegex(ValueError, "external"):
            resolve_prefab_names(
                [(99, 1)],
                "CAB-essentials.sharedAssets",
                references,
                index,
                scene_loader,
            )
        with self.assertRaisesRegex(ValueError, "not in the essentials dump"):
            prefab_array_pointers("MonoBehaviour Base\n", "prefabList")

        evidence = {
            "handlers": [
                {
                    "command": "create",
                    "type": "CreateConsoleCommand",
                    "source": (
                        "string text = (string)n.data[0]; "
                        "GameObject val = prefabList[i]; "
                        "string.Equals(((Object)val).name, text, "
                        "StringComparison.OrdinalIgnoreCase)"
                    ),
                }
            ]
        }
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "CreateConsoleCommand @2319.txt").write_text(dump)
            (root / "assets.xml").write_text(
                "<Assets><Asset><Name>CreateConsoleCommand</Name>"
                "<PathID>2319</PathID>"
                "<Source>/game/CAB-essentials.sharedAssets</Source>"
                "</Asset></Assets>"
            )
            references_path = root / "refs.json"
            references_path.write_text(json.dumps(references))
            # No bundle folder: resolution fails loudly instead of
            # listing no create values.
            with self.assertRaisesRegex(ValueError, "No bundle carries"):
                create_prefab_values(
                    evidence, root, references_path, root, scene_loader
                )
            from test_bundle_index import bundle_bytes

            bundles = root / "bundles"
            bundles.mkdir()
            (bundles / "drillablegold.bundle").write_bytes(
                bundle_bytes(["CAB-target"])
            )
            (bundles / "essentials.bundle").write_bytes(
                bundle_bytes(["CAB-essentials.sharedAssets"])
            )

            def folder_scene_loader(bundle):
                return scene_loader(Path(bundle.name))

            self.assertEqual(
                create_prefab_values(
                    evidence,
                    root,
                    references_path,
                    bundles,
                    folder_scene_loader,
                ),
                ["DrillableGold"],
            )

    def test_no_commands_fails_loudly(self):
        with self.assertRaises(ValueError):
            self.run_extract({"handlers": [], "registrations": []})

    def test_stale_schemaprobe_evidence_fails_loudly(self):
        # Evidence from a SchemaProbe predating allowed-value
        # extraction has no enums/registrations keys; publishing it
        # would silently show no values for any parameter.
        for evidence in (
            {"handlers": [{"command": "give"}], "failures": []},
            {"handlers": [{"command": "give"}], "registrations": [], "enums": {}},
        ):
            with tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                source = root / "evidence.json"
                source.write_text(json.dumps(evidence), encoding="utf-8")
                with self.assertRaisesRegex(ValueError, "SchemaProbe"):
                    extract(source, root / "commands.json")


    def test_scene_values_cross_checked_against_catalog(self):
        evidence = {
            "scenes": [
                {"name": "aurora", "path": "Assets/SubmarineScenes/Aurora.unity"},
                {"name": "rocketspace", "path": "Assets/Scenes/RocketSpace.unity"},
            ],
            "handlers": [
                {
                    "command": "sub",
                    "type": "ExampleCommands",
                    "method": "OnConsoleCommand_sub",
                    "callees": [],
                    "parameters": [],
                    "source": (
                        "OnConsoleCommand_sub(Notification n) { "
                        "string text = (string)n.data[0]; "
                        "LightmappedPrefabs.main.RequestScenePrefab(text, null); }"
                    ),
                }
            ],
        }
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source, output = root / "evidence.json", root / "commands.json"
            source.write_text(
                json.dumps(
                    {
                        "registrations": [],
                        "enums": {"Example.Mode": ["Off"]},
                        "enum_values": {},
                        "field_initializers": [],
                        **evidence,
                    }
                ),
                encoding="utf-8",
            )
            result = extract(
                source,
                output,
                None,
                {"Assets/SubmarineScenes/Aurora.unity"},
            )
        parameter = result["commands"][0]["parameters"][0]
        self.assertEqual(parameter["name"], "Scene")
        self.assertEqual(parameter["values"], ["aurora"])

if __name__ == "__main__":
    unittest.main()
