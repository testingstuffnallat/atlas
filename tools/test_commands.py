"""Synthetic console-command evidence; no copied game definitions."""

import json
import struct
import tempfile
import unittest
from pathlib import Path

from extract_commands import extract, key_domains, teleport_tables


class CommandExtractionTests(unittest.TestCase):
    def run_extract(self, evidence, teleport=None, domains=None):
        # Current SchemaProbe evidence always carries registrations and
        # enum member lists; synthetic cases only spell them out when
        # they are the point of the test.
        evidence = {
            "registrations": [],
            "enums": {"Example.Mode": ["Off", "On"]},
            **evidence,
        }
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
