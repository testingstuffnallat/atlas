import sys, unittest, argparse
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from script_progress import ScriptProgress, plan


class ScriptProgressTests(unittest.TestCase):
    def test_cached_and_live_scripts_share_overall_progress(self):
        events = []
        tracker = ScriptProgress(["cached.py", "live.py"], lambda **v: events.append(v))
        tracker.finish("cached.py")
        tracker.start("live.py")
        tracker.update(0.5)
        self.assertAlmostEqual(events[-1]["script_progress"], 0.6)
        self.assertEqual(events[-1]["script_total"], 2)
        self.assertEqual(events[-1]["script_completed"], 1)
        tracker.finish()
        tracker.complete()
        self.assertEqual(events[-1]["script_progress"], 1.0)

    def test_encyclopedia_plan_contains_statistics_without_models(self):
        scripts = plan(argparse.Namespace(section="encyclopedia"), "subnautica")
        self.assertIn("extract_encyclopedia.py", scripts)
        self.assertNotIn("extract_model_textures.py", scripts)

    def test_fragment_models_plan_is_optional_and_separate_from_map(self):
        from data_sections import CATALOG, selected

        scripts = plan(argparse.Namespace(section="fragment-models"), "subnautica")
        self.assertEqual(scripts, ["extract_fragment_models.py"])
        self.assertNotIn(
            "extract_fragment_models.py",
            plan(argparse.Namespace(section="map"), "subnautica"),
        )
        part = next(p for p in CATALOG if p["key"] == "fragment-models")
        self.assertEqual(part["group"], "Planning")
        self.assertEqual(part["files"], ["fragment-models"])
        self.assertEqual(part["requires"], ["metadata.json", "catalog.json"])
        self.assertEqual(
            [p["key"] for p in selected("fragment-models", "below-zero")],
            ["fragment-models"],
        )

    def test_below_zero_plan_excludes_subnautica_only_scripts(self):
        scripts = plan(argparse.Namespace(), "below-zero")
        self.assertNotIn("prepare_ion_cubes.py", scripts)
        self.assertNotIn("augment_ion_cubes.py", scripts)
        self.assertNotIn("extract_startmask.py", scripts)
        self.assertNotIn("extract_aurora_shape.py", scripts)
        original = plan(argparse.Namespace(), "subnautica")
        self.assertIn("augment_ion_cubes.py", original)
        self.assertIn("extract_startmask.py", original)

    def test_plan_rejects_unknown_game(self):
        with self.assertRaises(ValueError):
            plan(argparse.Namespace(), "subnautica-2")

    def test_model_imports_are_not_available_in_catalog(self):
        from data_sections import CATALOG

        self.assertFalse(
            any(
                part["key"] in ("encyclopedia-models", "encyclopedia-textures")
                for part in CATALOG
            )
        )

    def test_one_script_does_not_finish_overall_import_before_publication(self):
        events = []
        tracker = ScriptProgress(["one.py"], lambda **v: events.append(v))
        tracker.start("one.py")
        tracker.update(1.0)
        self.assertLess(events[-1]["script_progress"], 0.8)
        tracker.finish()
        self.assertEqual(events[-1]["script_progress"], 0.8)
        tracker.finalise(0.5)
        self.assertAlmostEqual(events[-1]["script_progress"], 0.9)
        tracker.complete()
        self.assertEqual(events[-1]["script_progress"], 1.0)

    def test_action_only_import_starts_at_zero_and_reports_real_action_progress(self):
        events = []
        tracker = ScriptProgress([], lambda **v: events.append(v))
        self.assertEqual(events[-1]["script_progress"], 0.0)
        tracker.action(0.5)
        self.assertEqual(events[-1]["script_progress"], 0.4)
        tracker.finalise(0.5)
        self.assertEqual(events[-1]["script_progress"], 0.9)

    def test_phase_progress_is_monotonic_when_a_new_counter_restarts(self):
        events = []
        tracker = ScriptProgress(["base.py"], lambda **v: events.append(v))
        tracker.start("base.py")
        tracker.update(0.3, absolute=True)
        tracker.update(0.31, absolute=True)
        tracker.update(0.8, absolute=True)
        tracker.update(0.1, absolute=True)
        values = [e["script_progress"] for e in events]
        self.assertEqual(values, sorted(values))

    def test_parallel_steps_report_individual_state_and_fraction(self):
        import threading
        events = []
        tracker = ScriptProgress(["a.py", "b.py", "c.py"], lambda **v: events.append(v))
        def work(name, fraction):
            tracker.start(name)
            tracker.update(fraction)
        threads = [threading.Thread(target=work, args=("a.py", 0.5)),
                   threading.Thread(target=work, args=("b.py", 1.0))]
        for t in threads: t.start()
        for t in threads: t.join()
        steps = {s["name"]: s for s in events[-1]["steps"]}
        self.assertEqual(steps["a.py"]["state"], "active")
        self.assertEqual(steps["b.py"]["state"], "active")
        self.assertEqual(steps["c.py"]["state"], "pending")
        self.assertGreater(steps["b.py"]["fraction"], steps["a.py"]["fraction"])
        tracker.finish("a.py")
        steps = {s["name"]: s for s in events[-1]["steps"]}
        self.assertEqual(steps["a.py"], {"name": "a.py", "state": "done", "fraction": 1.0})
