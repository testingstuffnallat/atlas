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

    def test_texture_without_its_mesh_auto_includes_the_mesh(self):
        # A checkbox enabled alone completes alone: textures pull
        # in their matching mesh instead of failing the selection.
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = self.worker(Path(temp))
            with patch("import_game.emit"):
                worker.execute_setup("mini2-2m", "", "full-quarter")
            self.assertIn(("map", True), calls)
            self.assertIn(("profile", "full-quarter", True), calls)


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

    def test_file_join_releases_before_producer_node_ends(self):
        # A consumer joining on a generated file must not wait for
        # the producer's unrelated tail (terrain/publish): the
        # 573s log had base-planner idle ~312s for an optional file
        # ready at 221s while its producer node ended at 518s.
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = SetupSelection().worker(Path(temp))
            release_producer = threading.Event()
            order = []

            def producer(wait):
                data = worker.build / "data"
                (data / "encyclopedia-prefab-data.json").write_text("{}")
                worker._signal_ready("encyclopedia-prefab-data.json")
                order.append("signalled")
                release_producer.wait(timeout=10)
                order.append("producer-end")

            def consumer(wait):
                wait("base-planner")
                order.append("consumer-join")
                release_producer.set()

            nodes = [
                ("encyclopedia", [], {}, producer),
                (
                    "base-planner",
                    [],
                    {
                        "base-planner": [
                            (
                                "encyclopedia",
                                ("encyclopedia-prefab-data.json",),
                                "files-optional",
                            )
                        ]
                    },
                    consumer,
                ),
            ]
            with patch("import_game.emit"):
                worker._parallel_dag(nodes)
            self.assertLess(
                order.index("consumer-join"), order.index("producer-end")
            )

    def test_file_join_survives_producer_isolation_teardown(self):
        # Regression (6m10 log): planning signalled planning.json,
        # published and tore down its isolated build tree while
        # field-guide still waited on encyclopedia prefab data.
        # Field-guide then copied planning.json from the deleted
        # tree and failed "missing planning.json" despite planning
        # having run and published. Signalled files must be
        # snapshotted outside the producer tree.
        import shutil

        with tempfile.TemporaryDirectory() as temp:
            worker, calls = SetupSelection().worker(Path(temp))
            producer_build = Path(temp) / "build-planning"
            (producer_build / "data").mkdir(parents=True)
            consumer_build = Path(temp) / "build-field-guide"
            (consumer_build / "data").mkdir(parents=True)
            torn_down = threading.Event()
            copied = []

            def producer(wait):
                worker.build = producer_build
                (producer_build / "data/planning.json").write_text(
                    '{"fresh": true}'
                )
                (producer_build / "data/encyclopedia-prefab-data.json").write_text(
                    "{}"
                )
                worker._signal_ready(
                    "planning.json", "encyclopedia-prefab-data.json"
                )
                # Publish, then isolation teardown deletes the tree.
                shutil.rmtree(producer_build)
                torn_down.set()

            def consumer(wait):
                worker.build = consumer_build
                worker._local.wait_for = wait
                # Join only after the producer tree is gone, as
                # field-guide did behind the encyclopedia join.
                torn_down.wait(timeout=10)
                worker._await_dependencies("field-guide")
                copied.append(
                    (consumer_build / "data/planning.json").read_text()
                )

            nodes = [
                ("planning", [], {}, producer),
                (
                    "field-guide",
                    [],
                    {
                        "field-guide": [
                            ("planning", ("planning.json",), "files"),
                            (
                                "planning",
                                ("encyclopedia-prefab-data.json",),
                                "files",
                            ),
                        ]
                    },
                    consumer,
                ),
            ]
            with patch("import_game.emit"):
                worker._parallel_dag(nodes)
            self.assertEqual(copied, ['{"fresh": true}'])

    def test_dag_failure_does_not_abort_independent_or_optional_sections(self):
        # Regression: a crafting failure used to abort every sibling
        # through a shared event, so sections that had run for minutes
        # published nothing. Base-planner only uses crafting icons as
        # optional input, so it must finish and publish.
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = SetupSelection().worker(Path(temp))
            ended = []

            def addon(key, skip_textures=False, **kwargs):
                if key == "crafting":
                    raise ValueError("recipes boom")
                wait = kwargs.get("wait_for")
                if key == "base-planner" and wait:
                    wait("base-planner")
                ended.append(key)

            worker.execute_addon = addon
            with patch("import_game.emit"):
                with self.assertRaisesRegex(ValueError, "recipes boom"):
                    worker.execute_setup(
                        "mini2-2m", "crafting,base-planner", "mini2-2m"
                    )
            self.assertIn("base-planner", ended)
            self.assertIn("map", ended)

    def test_dag_optional_dependency_failure_degrades_planning(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = SetupSelection().worker(Path(temp))
            ended = []
            join_errors = []

            def addon(key, skip_textures=False, **kwargs):
                if key == "map":
                    raise ValueError("terrain boom")
                wait = kwargs.get("wait_for")
                if key == "planning" and wait:
                    try:
                        wait("planning")
                    except BaseException as error:
                        join_errors.append(error)
                        raise
                ended.append(key)

            worker.execute_addon = addon
            with patch("import_game.emit"):
                with self.assertRaisesRegex(ValueError, "terrain boom"):
                    worker.execute_setup(
                        "mini2-2m", "crafting,planning", "mini2-2m"
                    )
            # Crafting is independent of the map and still completes;
            # planning's overlay-sites input is optional in its tool,
            # so a map failure degrades databox routes instead of
            # losing planning entirely.
            self.assertIn("crafting", ended)
            self.assertIn("planning", ended)
            self.assertEqual(join_errors, [])

    def test_dag_partial_publish_satisfies_required_join(self):
        # A map that published its catalog before terrain failed still
        # supplies planning, even though the map node itself failed.
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = SetupSelection().worker(Path(temp))
            ended = []

            def addon(key, skip_textures=False, **kwargs):
                if key == "map":
                    worker._record_published("map", ["overlay-sites.json"])
                    raise import_game.PartialImport(
                        "map",
                        published=["sites"],
                        failed=["terrain"],
                        errors={"terrain": ValueError("terrain boom")},
                        failed_options=["map-mesh", "map-textures"],
                    )
                wait = kwargs.get("wait_for")
                if key == "planning" and wait:
                    wait("planning")
                ended.append(key)

            worker.execute_addon = addon
            with patch("import_game.emit"):
                with self.assertRaises(import_game.PartialImport):
                    worker.execute_setup("mini2-2m", "planning", "mini2-2m")
            self.assertIn("planning", ended)


class StandalonePrerequisiteTests(unittest.TestCase):
    """A checkbox enabled alone completes alone on a cold dataset."""

    def prepared(self, key, present=()):
        with tempfile.TemporaryDirectory() as temp:
            worker, _calls = SetupSelection().worker(Path(temp))
            for name in present:
                path = worker.output / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("{}")
            producers = []
            worker.execute_addon = lambda producer, **kw: producers.append(
                producer
            )
            with patch("import_game.emit"):
                worker._prepare_prerequisites(key)
            return producers

    def test_cold_sections_auto_import_prerequisites(self):
        self.assertEqual(self.prepared("terrain"), ["world"])
        self.assertEqual(
            self.prepared("terrain-colours"), ["world", "terrain"]
        )
        self.assertEqual(self.prepared("fragment-models"), ["world"])
        self.assertEqual(self.prepared("base-models"), ["world"])
        self.assertEqual(self.prepared("object-models"), ["world"])
        self.assertEqual(self.prepared("world_features"), ["world"])
        self.assertEqual(self.prepared("icons"), ["recipes"])
        self.assertEqual(self.prepared("audio"), ["event-entries"])
        self.assertEqual(self.prepared("planning"), ["sites"])
        self.assertEqual(
            self.prepared("encyclopedia"),
            ["world", "item-data", "sites", "recipes", "event-entries"],
        )
        self.assertEqual(
            self.prepared("field-guide"), ["encyclopedia", "planning"]
        )

    def test_warm_dataset_prepares_nothing(self):
        self.assertEqual(
            self.prepared(
                "terrain",
                present=("metadata.json", "slots.bin", "cave-batches.json"),
            ),
            [],
        )
        self.assertEqual(
            self.prepared("planning", present=("overlay-sites.json",)), []
        )
        self.assertEqual(self.prepared("crafting"), [])
        self.assertEqual(self.prepared("base-planner"), [])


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
                (worker.build / "data/field-guide.json").write_text("{}")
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
                    import_game.PartialImport,
                    "parent dataset.*encyclopedia-prefab-data",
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
            (worker.output / "manifest.json").write_text('{"source_assembly_sha256": "e020bdf568793dee747a220086c5e53c8b3af5abd959383a31297f303577efe6"}')
            def warm_field_guide():
                calls.append(("field-guide",))
                (worker.build / "data/field-guide.json").write_text("{}")

            worker.field_guide = warm_field_guide
            with patch("import_game.emit"):
                worker.execute_addon(
                    "field-guide",
                    wait_for=lambda join: None,
                    scheduled=True,
                    scheduled_supplies=(),
                )
            self.assertIn(("field-guide",), calls)

    def test_fresh_dataset_with_only_os_metadata_is_not_another_game(self):
        # Regression: Finder creates .DS_Store in a fresh data folder,
        # and Atlas may already have created map-artifacts/views. With
        # no manifest yet, that used to fail every section as though
        # the cache belonged to a different game.
        for metadata_name in (".DS_Store", "Thumbs.db", "desktop.ini"):
            with self.subTest(metadata_name=metadata_name):
                with tempfile.TemporaryDirectory() as temp:
                    worker, calls = self.worker(Path(temp))
                    (worker.output / metadata_name).write_bytes(b"metadata")
                    (worker.output / "map-artifacts/views/none--none").mkdir(
                        parents=True
                    )
                    worker.field_guide = lambda: (
                        worker.build / "data/field-guide.json"
                    ).write_text("{}")
                    with patch("import_game.emit"):
                        worker.execute_addon(
                            "field-guide",
                            wait_for=lambda join: None,
                            scheduled=True,
                            scheduled_supplies=(
                                "encyclopedia-prefab-data.json",
                                "planning.json",
                            ),
                        )
                    self.assertIn(("publish", "field-guide"), calls)

    def test_real_dataset_with_mismatched_manifest_still_fails(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = self.worker(Path(temp))
            (worker.output / ".DS_Store").write_bytes(b"metadata")
            (worker.output / "metadata.json").write_text("{}")
            (worker.output / "manifest.json").write_text(
                '{"game_id": "below-zero", '
                '"source_assembly_sha256": "different"}'
            )
            worker.field_guide = lambda: calls.append(("field-guide",))
            with patch("import_game.emit"):
                with self.assertRaisesRegex(
                    ValueError, "selected game differs from this cache"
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

    def test_setup_nodes_supply_field_guide_prerequisites(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = SetupSelection().worker(Path(temp))
            captured = {}
            worker._addon_in_isolation = (
                lambda key, **kwargs: captured.update({key: kwargs})
            )
            nodes = worker._setup_nodes(
                {
                    "encyclopedia-entries",
                    "encyclopedia-images",
                    "encyclopedia-details",
                    "recipes",
                    "icons",
                    "event-entries",
                    "audio",
                    "planning",
                    "field-guide",
                },
                lambda: None,
            )
            field_guide = next(node for node in nodes if node[0] == "field-guide")
            field_guide[3](lambda join: None)
            supplies = captured["field-guide"]["scheduled_supplies"]
            self.assertIn("encyclopedia-prefab-data.json", supplies)
            self.assertIn("planning.json", supplies)

    def test_exact_setup_sections_expand_only_legacy_aliases(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, _calls = self.worker(Path(temp))
            self.assertEqual(
                worker._exact_setup_sections("encyclopedia,recipes,world"),
                {
                    "encyclopedia-entries",
                    "encyclopedia-images",
                    "encyclopedia-details",
                    "recipes",
                    "world",
                },
            )
            self.assertEqual(
                worker._exact_setup_sections("field-guide"),
                {"field-guide"},
            )
            with self.assertRaises(ValueError):
                worker._exact_setup_sections("terrain")
            nodes = worker._setup_nodes(
                {"recipes"}, lambda: None, map_needed=False
            )
            self.assertEqual([node[0] for node in nodes], ["crafting"])

    def test_setup_nodes_fragment_models_join_map_and_planning(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, _calls = self.worker(Path(temp))
            nodes = worker._setup_nodes({"planning", "fragment-models"}, lambda: None)
            node = next(n for n in nodes if n[0] == "fragment-models")
            self.assertEqual(node[1], [])
            self.assertEqual(
                node[2],
                {
                    "fragment-models": [
                        ("map", ("metadata.json", "catalog.json"), "files"),
                        ("planning", ("planning.json",), "files-optional"),
                    ]
                },
            )
            nodes = worker._setup_nodes({"fragment-models"}, lambda: None)
            node = next(n for n in nodes if n[0] == "fragment-models")
            self.assertEqual(node[1], [])
            self.assertEqual(
                node[2],
                {"fragment-models": [("map", ("metadata.json", "catalog.json"), "files")]},
            )


class PartialPublishTests(unittest.TestCase):
    """Successful subparts publish; failed subparts preserve previous."""

    def worker(self, root, identity="below-zero"):
        worker = import_game.Importer.__new__(import_game.Importer)
        worker.identity = identity
        worker.args = SimpleNamespace(
            keep_work=True, cancel_file=None, terrain_resolution=4096
        )
        worker.output = root / "data"
        worker.output.mkdir()
        worker.scratch = root / "work"
        worker.scratch.mkdir()
        worker.build = worker.scratch / "build"
        (worker.build / "data").mkdir(parents=True)
        (worker.build / "work").mkdir()
        worker.game = root / "game"
        managed = worker.game / "Managed"
        managed.mkdir(parents=True)
        (managed / "Assembly-CSharp.dll").write_bytes(b"assembly")
        worker.schema = lambda **kwargs: None
        published = []
        worker._publish_addon = lambda *args: published.append(args)
        return worker, published

    def test_map_terrain_failure_publishes_world_catalog(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, published = self.worker(Path(temp))
            def map_data(textures=False, sample=False, **kwargs):
                for name in (
                    "metadata.json", "objects.bin", "slots.bin", "biomes.bin",
                    "cave-batches.json", "catalog.json", "tech-info.json",
                    "object-capabilities.json", "entity-identifiers.json",
                    "overlay-sites.json", "world-features.json",
                ):
                    (worker.build / "data" / name).write_text("{}")
                return {
                    "sampled": False,
                    "failures": {"map-terrain": RuntimeError("terrain boom")},
                }

            worker.map_data = map_data
            with patch("import_game.emit"):
                with self.assertRaises(import_game.PartialImport) as caught:
                    worker.execute_addon("map")
            error = caught.exception
            self.assertIn("world", error.published)
            self.assertIn("sites", error.published)
            self.assertEqual(
                set(error.failed), {"terrain", "mesh3d", "terrain-colours"}
            )
            self.assertEqual(
                error.failed_options, ("map-mesh", "map-textures")
            )
            self.assertEqual(len(published), 1)
            owned = published[0][3]
            self.assertIn("overlay-sites.json", owned)
            self.assertIn("catalog.json", owned)
            self.assertNotIn("mesh3d", owned)
            self.assertNotIn("terrain-colours", owned)
            self.assertFalse(any(name.startswith("depth-") for name in owned))

    def test_encyclopedia_details_failure_publishes_entries_and_prefabs(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, published = self.worker(Path(temp))
            def encyclopedia():
                (worker.build / "data/encyclopedia.json").write_text("{}")
                images = worker.build / "data/encyclopedia-images"
                images.mkdir(exist_ok=True)
                (images / "a.png").write_bytes(b"png")

            worker.encyclopedia = encyclopedia

            def prefabs():
                (worker.build / "data/encyclopedia-prefab-data.json").write_text("{}")
                return ("pda", "td")

            worker._encyclopedia_prefabs = prefabs

            def details(context):
                raise import_game.DependencyFailed("map failed")

            worker._encyclopedia_details = details
            with patch("import_game.emit"):
                with self.assertRaises(import_game.PartialImport) as caught:
                    worker.execute_addon("encyclopedia")
            error = caught.exception
            self.assertIn("encyclopedia-entries", error.published)
            self.assertIn("encyclopedia-images", error.published)
            self.assertEqual(error.failed, ("encyclopedia-details",))
            self.assertEqual(len(published), 1)
            owned = published[0][3]
            self.assertIn("encyclopedia.json", owned)
            self.assertIn("encyclopedia-prefab-data.json", owned)
            self.assertNotIn("encyclopedia-details.json", owned)

    def test_crafting_icons_failure_publishes_recipes(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, published = self.worker(Path(temp))
            worker.recipes = lambda icons=True: (
                worker.build / "data/recipes.json"
            ).write_text("{}")

            def icons():
                raise RuntimeError("icons boom")

            worker.icons = icons
            with patch("import_game.emit"):
                with self.assertRaises(import_game.PartialImport) as caught:
                    worker.execute_addon("crafting")
            self.assertEqual(caught.exception.published, ("recipes",))
            self.assertEqual(caught.exception.failed, ("icons",))
            self.assertEqual(published[0][3], ["recipes.json"])


class SilentDropTests(unittest.TestCase):
    def test_tool_producing_nothing_fails_part_not_sibling(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, published = PartialPublishTests().worker(Path(temp))
            worker.recipes = lambda icons=True: None  # exits, writes nothing

            def icons():
                folder = worker.build / "data/crafting-icons"
                folder.mkdir(exist_ok=True)
                (folder / "a.png").write_bytes(b"png")
                (worker.build / "data/crafting-icons.json").write_text("{}")

            worker.icons = icons
            with patch("import_game.emit"):
                with self.assertRaises(import_game.PartialImport) as caught:
                    worker.execute_addon("crafting")
            # Icons depend on recipes from this import, so both fail
            # rather than recipes publishing as a silent success.
            self.assertEqual(caught.exception.published, ())
            self.assertIn("recipes", caught.exception.failed)
            self.assertEqual(published, [])


class ManifestIdentityTests(unittest.TestCase):
    def test_dataset_without_manifest_identity_is_not_merged(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, published = PartialPublishTests().worker(Path(temp))
            (worker.output / "recipes.json").write_text("{}")
            worker.recipes = lambda icons=True: None
            worker.icons = lambda: None
            with patch("import_game.emit"):
                with self.assertRaisesRegex(ValueError, "differs from this cache"):
                    worker.execute_addon("crafting")
            self.assertEqual(published, [])
