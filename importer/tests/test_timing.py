"""Timing format, summary and log-marker tests (no game data needed)."""

import importlib.util, io, json, sys, tempfile, unittest
from contextlib import redirect_stdout
from pathlib import Path

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))
from timing import Timing, format_duration, format_elapsed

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


class SummaryTests(unittest.TestCase):
    def test_summary_sorted_aggregated_and_cache_marked(self):
        timing = Timing(clock=lambda: 1000.0)
        timing.record("stage", "Map", 481)
        timing.record("stage", "Encyclopedia", 192)
        timing.record("stage", "Crafting recipes", 0.4, cached=True)
        timing.record("tool", "extract_world.py", 120)
        timing.record("tool", "extract_world.py", 60)
        timing.record("tool", "Asset export: resources.assets", 2, cached=True)
        lines = timing.summary_lines(total=754)
        text = "\n".join(lines)
        self.assertIn("Total importer time: 12m 34s", text)
        self.assertLess(text.index("Map: 8m 01s"), text.index("Encyclopedia: 3m 12s"))
        self.assertIn("Crafting recipes: 0.4s (cached, restored)", text)
        self.assertIn("Section cache: 1 restored, 2 run", text)
        self.assertIn("extract_world.py: 3m 00s x2", text)
        self.assertIn("1 cached", text)


class LogMarkerTests(unittest.TestCase):
    def importer(self, root):
        imp = object.__new__(module.Importer)
        imp.build = root / "build"
        (imp.build / "data").mkdir(parents=True)
        imp.source_token = "game-v1"
        imp.identity = "subnautica"
        imp.completed = 0
        return imp

    def test_cached_stage_emits_start_finish_and_cache_markers(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))

            def stage():
                (imp.build / "data/out.json").write_text("{}")

            output = io.StringIO()
            with redirect_stdout(output):
                imp.cached_stage("recipes", stage)
                imp.cached_stage("recipes", stage)
            events = [json.loads(line) for line in output.getvalue().splitlines()]
            messages = [e["message"] for e in events]
            self.assertTrue(any(m.startswith("Starting Crafting recipes stage") for m in messages))
            self.assertTrue(any(m.startswith("Finished Crafting recipes stage in ") for m in messages))
            self.assertTrue(any("(cached, restored)" in m for m in messages))
            # Progress JSON stays parseable and carries elapsed time.
            self.assertTrue(all("elapsed_seconds" in e for e in events))
            summary = imp._timing().summary_lines()
            self.assertTrue(any("Crafting recipes" in line for line in summary))


if __name__ == "__main__":
    unittest.main()
