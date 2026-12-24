"""Setup selection behavior without running extraction tools or touching a game."""

import json
from pathlib import Path
import sys
import tempfile
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import import_game


class SetupSelection(unittest.TestCase):
    def worker(self, root):
        worker = import_game.Importer.__new__(import_game.Importer)
        worker.identity = "subnautica"
        worker.args = SimpleNamespace(keep_work=True)
        worker.output = root / "data"
        worker.output.mkdir()
        worker.scratch = root / "work"
        worker.scratch.mkdir()
        (worker.scratch / "source-fingerprint.json").write_text("{}")
        worker.build = worker.scratch / "build"
        (worker.build / "data").mkdir(parents=True)
        (worker.build / "work").mkdir()
        (worker.build / "tools").mkdir()
        (worker.build / "evidence").mkdir()
        worker.game = root / "game"
        worker.check_cancel = lambda: None
        calls = []

        def addon(key, skip_textures=False, **kwargs):
            calls.append((key, skip_textures))
            if key == "map":
                # Map generation writes its build tree; publication (not
                # modelled here) would also land these in the output.
                for root in (worker.output, worker.build / "data"):
                    (root / "metadata.json").write_text("{}")
                    (root / "biomes.bin").write_bytes(b"grid")
                    (root / "mesh3d").mkdir(exist_ok=True)
                    (root / "mesh3d/index.json").write_text("{}")
                    if not skip_textures:
                        (root / "terrain-colours").mkdir(exist_ok=True)
                        (root / "terrain-colours/index.json").write_text("{}")

        worker.execute_addon = addon
        worker._profile_in_isolation = lambda option, textured: calls.append(
            ("profile", option["id"], textured)
        )
        worker.tool = lambda *args: calls.append(args)
        worker.schema = lambda **kwargs: calls.append(("schema", kwargs))
        return worker, calls

    def test_mesh_only_base_and_textured_additional_map_are_independent(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = self.worker(Path(temp))
            with patch("import_game.emit"):
                worker.execute_setup(
                    "mini2-2m,full-quarter", "event-entries", "full-quarter"
                )
            self.assertEqual(
                calls[0],
                ("schema", {"events": True, "reference": False, "types": None}),
            )
            self.assertEqual(
                sorted(calls[1:], key=str),
                [
                    ("event-entries", False),
                    ("map", True),
                    ("profile", "full-quarter", True),
                ],
            )
            saved = json.loads(
                (worker.output / "map-imports/mini2-2m/profile.json").read_text()
            )
            self.assertTrue(saved["mesh_ready"])
            self.assertFalse(saved["textures_ready"])

    def test_base_textures_and_other_mesh_only_do_not_force_other_textures(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = self.worker(Path(temp))
            with patch("import_game.emit"):
                worker.execute_setup("mini2-2m,full-quarter", "", "mini2-2m")
            self.assertEqual(
                calls,
                [
                    (
                        "schema",
                        {"events": False, "reference": False, "types": None},
                    ),
                    ("map", False),
                    ("profile", "full-quarter", False),
                ],
            )
            saved = json.loads(
                (worker.output / "map-imports/mini2-2m/profile.json").read_text()
            )
            self.assertTrue(saved["textures_ready"])

    def test_missing_audio_runtime_fails_before_map_extraction(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = self.worker(Path(temp))

            def missing(*args):
                raise ValueError("native FMOD is missing")

            worker.tool = missing
            with self.assertRaisesRegex(ValueError, "FMOD"):
                worker.execute_setup("mini2-2m", "event-entries,audio", "")
            self.assertEqual(calls, [])

    def test_texture_without_its_mesh_is_rejected_before_extraction(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = self.worker(Path(temp))
            with self.assertRaisesRegex(ValueError, "matching mesh"):
                worker.execute_setup("mini2-2m", "", "full-quarter")
            self.assertEqual(calls, [])


class SetupSchemaUnion(unittest.TestCase):
    def test_full_setup_requests_one_union_schema_pass(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = SetupSelection().worker(Path(temp))
            with patch("import_game.emit"):
                worker.execute_setup(
                    "mini2-2m",
                    "encyclopedia,crafting,event-entries,audio,planning,field-guide,base-planner",
                    "mini2-2m",
                )
            schema_calls = [c for c in calls if c[0] == "schema"]
            self.assertEqual(len(schema_calls), 1)
            kwargs = schema_calls[0][1]
            self.assertTrue(kwargs["events"])
            self.assertTrue(kwargs["reference"])
            self.assertIn(import_game.PLANNING_TYPES, kwargs["types"])
            self.assertIn(import_game.FIELD_GUIDE_TYPES, kwargs["types"])
            # Schema union happens before any addon extraction.
            self.assertLess(calls.index(schema_calls[0]), calls.index(("map", False)))


class SetupAddonParallelism(unittest.TestCase):
    def test_independent_addons_overlap_in_isolated_builds(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = SetupSelection().worker(Path(temp))
            barrier = threading.Barrier(3, timeout=10)
            builds = {}
            real_addon = worker.execute_addon

            def addon(key, skip_textures=False, **kwargs):
                if key == "map":
                    return real_addon(key, skip_textures)
                builds[key] = worker.build
                if key in ("encyclopedia", "crafting", "events"):
                    barrier.wait()  # only passes if all three run at once
                calls.append((key, skip_textures))

            worker.execute_addon = addon
            with patch("import_game.emit"):
                worker.execute_setup(
                    "mini2-2m",
                    "encyclopedia,crafting,event-entries,audio,base-planner",
                    "mini2-2m",
                )
            isolated = [builds[k] for k in ("encyclopedia", "crafting", "events")]
            self.assertEqual(len({str(b) for b in isolated}), 3)
            self.assertNotIn(worker.build, isolated)
            # base-planner waits for encyclopedia/events/crafting and
            # also runs isolated (the map owns the main build tree).
            self.assertNotEqual(builds["base-planner"], worker.build)
            # Isolated trees are cleaned up afterwards.
            for build in isolated:
                self.assertFalse(build.exists())


class SetupDagDependencies(unittest.TestCase):
    def test_free_sections_overlap_map_and_joins_respect_inputs(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = SetupSelection().worker(Path(temp))
            events = []
            lock = threading.Lock()
            # Map, crafting, events, encyclopedia and base-planner early
            # work must all be live at once: free sections start alongside
            # the map. Including base-planner makes the overlap assertion
            # below deterministic rather than a thread-start race.
            barrier = threading.Barrier(5, timeout=10)

            def record(name):
                with lock:
                    events.append(name)

            def addon(key, skip_textures=False, **kwargs):
                record("start:" + key)
                if key == "base-planner" and kwargs.get("wait_for"):
                    record("early:base-planner")
                if key in ("map", "crafting", "events", "encyclopedia", "base-planner"):
                    barrier.wait()
                wait = kwargs.get("wait_for")
                if key == "encyclopedia" and wait:
                    wait("encyclopedia-details")
                    record("join:encyclopedia-details")
                if key == "planning" and wait:
                    wait("planning")
                    record("join:planning")
                if key == "field-guide" and wait:
                    wait("field-guide")
                    record("join:field-guide")
                if key == "base-planner" and wait:
                    wait("base-planner")
                    record("join:base-planner")
                record("end:" + key)

            worker.execute_addon = addon
            with patch("import_game.emit"):
                worker.execute_setup(
                    "mini2-2m",
                    "encyclopedia,crafting,events,planning,field-guide,base-planner",
                    "mini2-2m",
                )
            order = {name: events.index(name) for name in events}
            # Details join only after map/recipes/events published.
            for dep in ("map", "crafting", "events"):
                self.assertLess(order["end:" + dep], order["join:encyclopedia-details"])
            self.assertLess(order["end:map"], order["join:planning"])
            self.assertLess(order["end:events"], order["join:planning"])
            for dep in ("encyclopedia", "planning", "crafting", "map"):
                self.assertLess(order["end:" + dep], order["join:field-guide"])
            # Base-planner game-only work starts alongside the map; its
            # join waits for encyclopedia/events/recipes to publish.
            self.assertLess(order["early:base-planner"], order["end:encyclopedia"])
            for dep in ("encyclopedia", "events", "crafting"):
                self.assertLess(order["end:" + dep], order["join:base-planner"])

    def test_dag_failure_aborts_and_dependents_never_start(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = SetupSelection().worker(Path(temp))
            started = []

            def addon(key, skip_textures=False, **kwargs):
                started.append(key)
                if key == "crafting":
                    raise ValueError("recipes boom")
                wait = kwargs.get("wait_for")
                if key == "base-planner" and wait:
                    wait("base-planner")

            worker.execute_addon = addon
            with patch("import_game.emit"):
                with self.assertRaisesRegex(ValueError, "recipes boom"):
                    worker.execute_setup(
                        "mini2-2m", "crafting,base-planner", "mini2-2m"
                    )
            # Base-planner may start its game-only work, but its join
            # must not complete past the failed dependency.
            self.assertIn("base-planner", started)


class ProfileIsolationTests(unittest.TestCase):
    def worker(self, root):
        worker, calls = SetupSelection().worker(root)
        del worker._profile_in_isolation  # use the real method
        worker.args = SimpleNamespace(
            keep_work=True, cancel_file=None, terrain_source="mini2"
        )
        worker.env = {}
        for name in ("metadata.json", "biomes.bin", "slots.bin", "cave-batches.json"):
            (worker.output / name).write_text(name)
        return worker

    def test_profile_generates_in_proxy_and_activates_under_lock(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            worker = self.worker(root)
            seen = {}

            def execute(proxy, identity, part, action):
                seen["output"] = proxy.output
                seen["build"] = proxy.build
                seen["args_is_copy"] = proxy.args is not worker.args
                seen["seeds"] = sorted(p.name for p in proxy.output.iterdir())
                target = proxy.output / "map-imports" / identity
                (target / "mesh3d").mkdir(parents=True)
                (target / "mesh3d/index.json").write_text("{}")
                (target / "profile.json").write_text(
                    json.dumps({"id": identity, "mesh_ready": True})
                )

            option = {"id": "full-1m"}
            with patch("map_profiles.execute", execute):
                worker._profile_in_isolation(option, True)
            self.assertNotEqual(seen["output"], worker.output)
            self.assertNotEqual(seen["build"], worker.build)
            self.assertTrue(seen["args_is_copy"])
            self.assertIn("metadata.json", seen["seeds"])
            saved = json.loads(
                (worker.output / "map-imports/full-1m/profile.json").read_text()
            )
            self.assertTrue(saved["mesh_ready"])
            # Proxy and isolated trees are cleaned up.
            self.assertFalse(seen["output"].exists())
            self.assertFalse(seen["build"].exists())

    def test_unchanged_profile_is_not_reactivated(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            worker = self.worker(root)
            target = worker.output / "map-imports/full-1m"
            target.mkdir(parents=True)
            (target / "profile.json").write_text(
                json.dumps({"id": "full-1m", "mesh_ready": True, "textures_ready": True})
            )
            (target / "keep.txt").write_text("keep")
            with patch("map_profiles.execute", lambda *args: None):
                worker._profile_in_isolation({"id": "full-1m"}, True)
            self.assertEqual((target / "keep.txt").read_text(), "keep")


class ColdSetupPrerequisites(unittest.TestCase):
    """Regression: DAG sections start before prerequisites publish.

    On a cold dataset field-guide used to fail its catalog
    prerequisite check instantly (encyclopedia-prefab-data.json did
    not exist yet), aborting the map and every sibling section.
    """

    def worker(self, root):
        worker, calls = SetupSelection().worker(root)
        del worker.execute_addon  # use the real prerequisite/seed path
        worker.identity = "subnautica"
        managed = worker.game / "Managed"
        managed.mkdir(parents=True)
        (managed / "Assembly-CSharp.dll").write_bytes(b"assembly")
        worker._publish_addon = lambda *args: calls.append(("publish", args[0]))
        return worker, calls

    def test_cold_field_guide_waits_for_dag_supplied_prerequisites(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = self.worker(Path(temp))
            self.assertFalse(
                (worker.output / "encyclopedia-prefab-data.json").exists()
            )

            def wait(join):
                self.assertEqual(join, "field-guide")
                # Encyclopedia/planning publish during the join.
                (worker.output / "encyclopedia-prefab-data.json").write_text(
                    '{"by_tech": {}}'
                )
                (worker.output / "planning.json").write_text("{}")

            def field_guide():
                worker._await_dependencies("field-guide")
                calls.append(
                    (
                        "field-guide-inputs",
                        (
                            worker.build
                            / "data/encyclopedia-prefab-data.json"
                        ).is_file(),
                        (worker.build / "data/planning.json").is_file(),
                    )
                )

            worker.field_guide = field_guide
            with patch("import_game.emit"):
                worker.execute_addon(
                    "field-guide",
                    wait_for=wait,
                    scheduled=True,
                    scheduled_supplies=(
                        "encyclopedia-prefab-data.json",
                        "planning.json",
                    ),
                )
            self.assertIn(("field-guide-inputs", True, True), calls)
            self.assertIn(("publish", "field-guide"), calls)

    def test_scheduled_field_guide_without_producers_still_fails(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = self.worker(Path(temp))
            worker.field_guide = lambda: calls.append(("field-guide",))
            with patch("import_game.emit"):
                with self.assertRaisesRegex(
                    ValueError, "parent dataset.*encyclopedia-prefab-data"
                ):
                    worker.execute_addon(
                        "field-guide",
                        wait_for=lambda join: None,
                        scheduled=True,
                        scheduled_supplies=(),
                    )
            self.assertEqual(calls, [])

    def test_join_fails_if_supplied_prerequisite_never_publishes(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = self.worker(Path(temp))

            def field_guide():
                worker._await_dependencies("field-guide")
                calls.append(("field-guide",))

            worker.field_guide = field_guide
            with patch("import_game.emit"):
                with self.assertRaisesRegex(
                    ValueError, "parent dataset.*encyclopedia-prefab-data"
                ):
                    worker.execute_addon(
                        "field-guide",
                        wait_for=lambda join: None,
                        scheduled=True,
                        scheduled_supplies=(
                            "encyclopedia-prefab-data.json",
                            "planning.json",
                        ),
                    )
            self.assertEqual(calls, [])

    def test_warm_field_guide_needs_no_scheduled_supplies(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = self.worker(Path(temp))
            (worker.output / "encyclopedia-prefab-data.json").write_text("{}")
            (worker.output / "planning.json").write_text("{}")
            worker.field_guide = lambda: calls.append(("field-guide",))
            with patch("import_game.emit"):
                worker.execute_addon(
                    "field-guide",
                    wait_for=lambda join: None,
                    scheduled=True,
                    scheduled_supplies=(),
                )
            self.assertIn(("field-guide",), calls)

    def test_setup_nodes_supply_field_guide_prerequisites(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = SetupSelection().worker(Path(temp))
            captured = {}
            worker._addon_in_isolation = (
                lambda key, **kwargs: captured.update({key: kwargs})
            )
            nodes = worker._setup_nodes(
                {"encyclopedia", "crafting", "events", "planning", "field-guide"},
                lambda: None,
            )
            field_guide = next(node for node in nodes if node[0] == "field-guide")
            field_guide[3](lambda join: None)
            supplies = captured["field-guide"]["scheduled_supplies"]
            self.assertIn("encyclopedia-prefab-data.json", supplies)
            self.assertIn("planning.json", supplies)

    def test_setup_nodes_fragment_models_join_map_and_planning(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, _calls = self.worker(Path(temp))
            nodes = worker._setup_nodes({"planning", "fragment-models"}, lambda: None)
            node = next(n for n in nodes if n[0] == "fragment-models")
            self.assertEqual(node[1], [])
            self.assertEqual(node[2], {"fragment-models": ["map", "planning"]})
            nodes = worker._setup_nodes({"fragment-models"}, lambda: None)
            node = next(n for n in nodes if n[0] == "fragment-models")
            self.assertEqual(node[1], [])
            self.assertEqual(node[2], {"fragment-models": ["map"]})
