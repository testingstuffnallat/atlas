import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import import_game
import orchestrator


class FailureSummaryTests(unittest.TestCase):
    def test_raw_command_log_and_path_are_not_displayed(self):
        raw = (
            "COMMAND ['dotnet', 'C:\\\\Users\\\\user\\\\SchemaProbe.dll']\n"
            "System.IO.FileLoadException: Could not load file or assembly "
            "'C:\\\\Users\\\\user\\\\SchemaProbe.dll'. The assembly architecture "
            "is not compatible with the current process architecture.\n"
            "Traceback (most recent call last):\n"
        )
        message = orchestrator.concise_failure_message(raw, "Game Schema")
        self.assertEqual(
            message, "Game Schema failed: .NET architecture incompatible"
        )
        self.assertNotIn("COMMAND", message)
        self.assertNotIn("C:\\", message)

    def test_windows_dll_init_status_is_concise(self):
        self.assertEqual(
            orchestrator.concise_failure_message(
                "Overlay Sites failed (exit -1073741502)", "Placed Objects"
            ),
            "Placed Objects failed: Windows helper startup failed (DLL initialisation)",
        )

    def test_relative_node_path_is_not_redacted(self):
        raw = (
            "ValueError: No Cyclops room trigger BoxCollider under "
            "FX/FireSpawnPoints/LowerSeamothRoom (3 descendant nodes)"
        )
        self.assertEqual(orchestrator.concise_failure_message(raw), raw)

    def test_nested_dependency_text_collapses(self):
        raw = "Also Required data failed to import: A: COMMAND [x] " + "x" * 5000
        self.assertEqual(
            orchestrator.concise_failure_message(raw),
            "Required data failed to import",
        )

    def test_dotnet_framework_missing_detail_surfaces(self):
        tail = (
            "COMMAND ['dotnet', 'SchemaProbe.dll']\n"
            "You must install or update .NET to run this application.\n"
            "Framework: 'Microsoft.NETCore.App', version '8.0.24' (arm64)\n"
        )
        self.assertEqual(
            import_game.child_failure_detail(tail),
            "You must install or update .NET to run this application.",
        )

    def test_dotnet_roll_forward_allows_newer_major(self):
        source = Path(import_game.__file__).read_text(encoding="utf8")
        self.assertIn('DOTNET_ROLL_FORWARD="Major"', source)
        self.assertNotIn('DOTNET_ROLL_FORWARD="Minor"', source)


if __name__ == "__main__":
    unittest.main()
