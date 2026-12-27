"""Timing format and log-marker tests (no game data needed)."""

import importlib.util, io, json, sys, tempfile, unittest
from contextlib import redirect_stdout
from pathlib import Path

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))
from timing import format_duration, format_elapsed

spec = importlib.util.spec_from_file_location("import_game", BASE / "import_game.py")
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class FormatTests(unittest.TestCase):
    def test_elapsed_clock(self):
        self.assertEqual(format_elapsed(0), "00:00:00")
        self.assertEqual(format_elapsed(204), "00:03:24")
        self.assertEqual(format_elapsed(3725), "01:02:05")
        self.assertEqual(format_elapsed(-5), "00:00:00")

    def test_duration(self):
        self.assertEqual(format_duration(0.42), "0.4s")
        self.assertEqual(format_duration(12.4), "12s")
        self.assertEqual(format_duration(192), "3m 12s")
        self.assertEqual(format_duration(3840), "1h 04m")




class LogMarkerTests(unittest.TestCase):
    def importer(self, root):
        imp = object.__new__(module.Importer)
        imp.build = root / "build"
        (imp.build / "data").mkdir(parents=True)
        imp.source_token = "game-v1"
        imp.identity = "subnautica"
        imp.completed = 0
        return imp


if __name__ == "__main__":
    unittest.main()
