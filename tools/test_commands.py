"""Synthetic console-command evidence; no copied game definitions."""

import json
import tempfile
import unittest
from pathlib import Path

from extract_commands import extract


class CommandExtractionTests(unittest.TestCase):
    def run_extract(self, evidence):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "evidence.json"
            output = root / "commands.json"
            source.write_text(json.dumps(evidence), encoding="utf-8")
            return extract(source, output)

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
                ("Arg3", "Number", True),
            ],
        )
        self.assertEqual(
            [p["type"] for p in by_name["warp"]["parameters"]],
            ["TechType", "Boolean"],
        )
        self.assertEqual(by_name["registered"]["parameters"], [])
        self.assertIn("<Tech Type: Text>", by_name["give"]["usage"])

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

    def test_no_commands_fails_loudly(self):
        with self.assertRaises(ValueError):
            self.run_extract({"handlers": [], "registrations": []})


if __name__ == "__main__":
    unittest.main()
