"""Asset-free tests: fake layouts and cancellation never need copied game data."""

import argparse, hashlib, importlib.util, json, re, struct, subprocess, sys, tempfile, threading, unittest
from pathlib import Path

MODULE = Path(__file__).resolve().parents[1] / "import_game.py"
spec = importlib.util.spec_from_file_location("import_game", MODULE)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class ImporterTests(unittest.TestCase):
    def layout(self, root):
        for name in [
            "Managed/Assembly-CSharp.dll",
            "resources.assets",
            "StreamingAssets/SNUnmanagedData/prefabs.db",
            "StreamingAssets/SNUnmanagedData/Build18/biomeMap.bin",
            "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json",
            "StreamingAssets/aa/StandaloneWindows64/fake.bundle",
        ]:
            p = root / name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(b"")

    def test_fragment_validator_detects_stale_provenance(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            folder = root / "fragment-models"
            (folder / "textures").mkdir(parents=True)
            mesh = (
                b"ATLAS3D1"
                + struct.pack("<II6f", 3, 3, 0, 0, 0, 1, 1, 1)
                + b"\0" * (3 * 24)
                + struct.pack("<3I", 0, 1, 2)
            )
            (folder / "Part.bin").write_bytes(mesh)
            (folder / "textures/Part.uv.bin").write_bytes(b"\0" * 24)
            (folder / "textures/Part.json").write_text(
                json.dumps(
                    {
                        "mesh_sha256": hashlib.sha256(mesh).hexdigest(),
                        "uv_file": "Part.uv.bin",
                    }
                )
            )
            (root / "planning.json").write_text("{}")
            (folder / "index.json").write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "models": [
                            {"mesh": "Part.bin", "vertices": 3, "triangles": 1}
                        ],
                        "omitted": [],
                        "provenance": {
                            "inputs": {
                                "planning.json": hashlib.sha256(b"{}").hexdigest()
                            }
                        },
                    }
                )
            )
            module.validate_fragment_models(root)
            (folder / "index.json").write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "models": [],
                        "omitted": [{"tech": "SeamothFragment"}],
                        "provenance": {
                            "warnings": [
                                "Addressables catalog unavailable (ValueError: bad)"
                            ]
                        },
                    }
                )
            )
            module.validate_fragment_models(root)
            (folder / "index.json").write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "models": [{"mesh": "Part.bin", "vertices": 3, "triangles": 1}],
                        "omitted": [],
                        "provenance": {
                            "inputs": {
                                "planning.json": hashlib.sha256(b"{}").hexdigest()
                            }
                        },
                    }
                )
            )
            (root / "planning.json").write_text('{"changed": true}')
            with self.assertRaisesRegex(ValueError, "stale"):
                module.validate_fragment_models(root)

    def test_windows_install_and_data_root_are_normalized(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            game = root / "Subnautica_Data"
            self.layout(game)
            self.assertEqual(
                module.normalize_game(root),
                (game, game / "StreamingAssets/aa/StandaloneWindows64"),
            )
            self.assertEqual(module.normalize_game(game)[0], game)

    def test_below_zero_app_layout_and_identity(self):
        with tempfile.TemporaryDirectory() as temp:
            app = Path(temp) / "SubnauticaZero.app"
            data = app / "Contents/Resources/Data"
            self.layout(data)
            world = data / "StreamingAssets/SNUnmanagedData"
            (world / "Build18/biomeMap.bin").unlink()
            (world / "Expansion").mkdir()
            (world / "Expansion/biomeMap.bin").touch()
            self.assertEqual(module.normalize_game(app)[0], data.resolve())
            self.assertEqual(module.game_id(data), "below-zero")
            output = Path(temp) / "output"
            with self.assertRaisesRegex(ValueError, "not subnautica"):
                module.Importer(
                    argparse.Namespace(game=app, game_id="subnautica", output=output)
                )
            self.assertFalse(output.exists())
            output.mkdir()
            (output / "manifest.json").write_text('{"source_assembly_sha256":"old"}')
            with self.assertRaisesRegex(ValueError, "another game's data"):
                module.Importer(
                    argparse.Namespace(
                        game=app, game_id="below-zero", output=output, section="recipes"
                    )
                )
            self.assertEqual(
                json.loads((output / "manifest.json").read_text()),
                {"source_assembly_sha256": "old"},
            )

    def test_below_zero_setup_rejects_mini2_map_imports(self):
        obj = object.__new__(module.Importer)
        obj.identity = "below-zero"
        with self.assertRaisesRegex(ValueError, "Mini2 map imports"):
            obj.execute_setup("mini2-2m", "")
        import map_profiles

        fake = type(
            "Fake",
            (),
            {
                "profile": module.profile_for_id("below-zero"),
                "output": Path("/nonexistent"),
                "scratch": Path("/nonexistent"),
                "args": argparse.Namespace(),
                "check_cancel": lambda self: None,
            },
        )()
        with self.assertRaisesRegex(ValueError, "Mini2 map imports"):
            map_profiles.execute(fake, "mini2-2m")

    def test_wrong_game_layout_fails_before_tools(self):
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaises(ValueError):
                module.normalize_game(Path(temp))

    def test_cancel_keeps_existing_cache_and_does_not_launch_tools(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            game = root / "game"
            self.layout(game)
            output = root / "cache"
            output.mkdir()
            (output / "old.txt").write_text("keep")
            cancel = root / "cancel"
            cancel.touch()
            asset = root / "AssetStudio.dll"
            asset.touch()
            result = subprocess.run(
                [
                    sys.executable,
                    str(MODULE),
                    "--game",
                    str(game),
                    "--output",
                    str(output),
                    "--assetstudio",
                    str(asset),
                    "--dotnet",
                    sys.executable,
                    "--cancel-file",
                    str(cancel),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
            self.assertEqual((output / "old.txt").read_text(), "keep")
            self.assertEqual(
                json.loads(result.stdout.splitlines()[-1])["event"], "cancelled"
            )

    def test_cancel_terminates_running_child(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            game = root / "game"
            self.layout(game)
            cancel = root / "cancel"
            args = argparse.Namespace(
                game=game,
                output=root / "cache",
                dotnet=sys.executable,
                cancel_file=cancel,
            )
            importer = module.Importer(args)
            timer = threading.Timer(0.3, cancel.touch)
            timer.start()
            try:
                with self.assertRaises(module.ImportCancelled):
                    importer.run([sys.executable, "-c", "import time;time.sleep(30)"])
            finally:
                timer.join()
            self.assertFalse((root / "cache").exists())

    def test_game_directory_is_not_an_output_destination(self):
        with tempfile.TemporaryDirectory() as temp:
            game = Path(temp) / "game"
            self.layout(game)
            asset = Path(temp) / "AssetStudio.dll"
            asset.touch()
            result = subprocess.run(
                [
                    sys.executable,
                    str(MODULE),
                    "--game",
                    str(game),
                    "--output",
                    str(game / "generated"),
                    "--assetstudio",
                    str(asset),
                    "--dotnet",
                    sys.executable,
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 1)
            self.assertFalse((game / "generated").exists())

    def test_retry_exports_replace_only_their_own_work_directory(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            game = root / "game"
            self.layout(game)
            args = argparse.Namespace(
                game=game,
                output=root / "cache",
                dotnet="dotnet",
                assetstudio="AssetStudio.dll",
                cancel_file=None,
            )
            importer = module.Importer(args)
            destination = importer.build / "work/aurora-dump"
            destination.mkdir()
            (destination / "stale.txt").write_text("old")
            sibling = importer.build / "work/keep.txt"
            sibling.write_text("keep")

            def export(command, **kwargs):
                self.assertFalse((destination / "stale.txt").exists())
                # Exports land in a cache staging directory, then materialise
                # into the destination; write where AssetStudio would.
                produced = Path(command[command.index("-o") + 1])
                (produced / "fresh.txt").write_text("current")

            importer.run = export
            importer.asset(game / "resources.assets", destination)
            self.assertTrue((destination / "fresh.txt").is_file())
            self.assertEqual(sibling.read_text(), "keep")
            with self.assertRaisesRegex(ValueError, "dedicated"):
                importer.asset(game / "resources.assets", game)

    def test_raw_log_command_and_stage_markers_carry_elapsed_timestamps(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            imp = object.__new__(module.Importer)
            imp.log = root / "import.log"
            imp.build = root
            imp.env = {}
            imp.args = argparse.Namespace(cancel_file=None)
            imp.completed = 0
            imp.step("Map")
            imp.run(
                [sys.executable, "-c", "print('hello')"], label="demo.py"
            )
            text = imp.log.read_text(encoding="utf8")
            stamp = r"\[\d{2}:\d{2}:\d{2}\]"
            self.assertRegex(text, stamp + r" STAGE Map")
            self.assertRegex(text, stamp + r" COMMAND \[")
            self.assertIn("hello", text)
            self.assertRegex(text, stamp + r" Finished demo\.py in ")

    def test_incomplete_dataset_fails_validation(self):
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaisesRegex(ValueError, "required files"):
                module.validate_data(Path(temp))

    def test_extraction_report_with_decode_errors_fails_validation(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            # No report: the stage exit code is the primary gate.
            module.validate_extraction_report(root)
            (root / "extraction-report.json").write_text(
                json.dumps(
                    {
                        "files": 2,
                        "stats": {"BatchObjectsCache_ok": 1},
                        "errors": [["CellsCache/a.bin", "ValueError: truncated"]],
                    }
                )
            )
            with self.assertRaisesRegex(ValueError, "partial map"):
                module.validate_extraction_report(root)
            (root / "extraction-report.json").write_text(
                json.dumps(
                    {
                        "files": 2,
                        "stats": {"BatchObjectsCache_ok": 1},
                        "errors": [],
                    }
                )
            )
            with self.assertRaisesRegex(ValueError, "accounted for 1 of 2"):
                module.validate_extraction_report(root)
            (root / "extraction-report.json").write_text(
                json.dumps(
                    {
                        "files": 2,
                        "stats": {"BatchObjectsCache_ok": 1, "CellsCache_ok": 1},
                        "errors": [],
                    }
                )
            )
            module.validate_extraction_report(root)


if __name__ == "__main__":
    unittest.main()


class SectionCacheTests(unittest.TestCase):
    def importer(self, root):
        imp = object.__new__(module.Importer)
        imp.build = root / "build"
        (imp.build / "data").mkdir(parents=True)
        imp.source_token = "game-v1"
        imp.identity = "subnautica"
        imp.source_groups = {"catalog": [["catalog.json", "v1"]]}
        imp.completed = 0
        return imp

    def test_cached_stage_skips_unchanged_and_restores_outputs(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            imp = self.importer(root)
            calls = []

            def stage():
                calls.append(1)
                (imp.build / "data/out.json").write_text('{"v":1}')
                folder = imp.build / "data/models"
                folder.mkdir(exist_ok=True)
                (folder / "a.bin").write_bytes(b"mesh")

            imp.cached_stage("recipes", stage)
            # Simulate cleanup pruning data between imports.
            import shutil

            shutil.rmtree(imp.build / "data")
            (imp.build / "data").mkdir()
            imp.cached_stage("recipes", stage)
            self.assertEqual(len(calls), 1)
            self.assertEqual((imp.build / "data/out.json").read_text(), '{"v":1}')
            self.assertEqual((imp.build / "data/models/a.bin").read_bytes(), b"mesh")

    def test_cached_stage_invalidates_on_input_or_code_change(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            imp = self.importer(root)
            calls = []

            def stage():
                calls.append(1)
                (imp.build / "data/out.json").write_text(str(len(calls)))

            imp.cached_stage("recipes", stage)
            # Input group the section reads changes: rerun.
            imp.source_groups = {"catalog": [["catalog.json", "v2"]]}
            imp.cached_stage("recipes", stage)
            # Producing code changes: rerun.
            imp._stage_code_fp[("recipes", "subnautica")] = "code-v2"
            imp.cached_stage("recipes", stage)
            imp.cached_stage("recipes", stage, extra={"icons": False})
            self.assertEqual(len(calls), 4)

    def test_cached_stage_rejects_missing_or_empty_outputs(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))
            with self.assertRaisesRegex(ValueError, "did not generate"):
                imp.cached_stage(
                    "recipes",
                    lambda: (imp.build / "data/recipes.json").write_text("{}"),
                    entries=["recipes.json", "crafting-icons"],
                )
            # Nothing was cached as a successful section.
            self.assertFalse(
                (imp.build / "work/section-cache/recipes").exists()
            )
            with self.assertRaisesRegex(ValueError, "did not generate"):
                imp.cached_stage(
                    "recipes",
                    lambda: (imp.build / "data/recipes.json").write_bytes(b""),
                    entries=["recipes.json"],
                )
            with self.assertRaisesRegex(ValueError, "generated no outputs"):
                imp.cached_stage("recipes", lambda: None)

    def test_cached_stage_subset_record_is_not_a_hit(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))
            calls = []

            def stage():
                calls.append(1)
                (imp.build / "data/recipes.json").write_text("{}")
                icons = imp.build / "data/crafting-icons"
                icons.mkdir(exist_ok=True)
                (icons / "a.png").write_bytes(b"png")

            imp.cached_stage(
                "recipes", stage, entries=["recipes.json", "crafting-icons"]
            )
            # Simulate a record written by an older importer that
            # cached only part of the section.
            record = imp.build / "work/section-cache/recipes/fingerprint.json"
            doc = json.loads(record.read_text())
            doc["entries"] = {"recipes.json": doc["entries"]["recipes.json"]}
            record.write_text(json.dumps(doc))
            imp.cached_stage(
                "recipes", stage, entries=["recipes.json", "crafting-icons"]
            )
            self.assertEqual(len(calls), 2)

    def test_cached_stage_reruns_when_cache_entry_corrupted(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            imp = self.importer(root)
            calls = []

            def stage():
                calls.append(1)
                (imp.build / "data/out.json").write_text("good")

            imp.cached_stage("recipes", stage)
            cached = imp.build / "work/section-cache/recipes/files/out.json"
            cached.write_text("corrupted-longer")
            imp.cached_stage("recipes", stage)
            self.assertEqual(len(calls), 2)
            self.assertEqual((imp.build / "data/out.json").read_text(), "good")


class ParallelStageTests(unittest.TestCase):
    def importer(self, root):
        imp = object.__new__(module.Importer)
        imp.scratch = root
        imp.args = argparse.Namespace(cancel_file=None)
        imp.completed = 0
        return imp

    def test_parallel_stages_overlap_with_separate_logs(self):
        import threading

        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))
            seen = {}
            # All three stages must be running at once to pass the barrier;
            # serial execution would time out with BrokenBarrierError. This
            # proves overlap without a flaky wall-clock threshold.
            barrier = threading.Barrier(3)

            def make(name):
                def run():
                    seen[name] = (imp.stage, imp.log.name)
                    barrier.wait(timeout=30)

                return run

            imp.parallel_stages([(n, make(n)) for n in ("a", "b", "c")])
            self.assertEqual(
                seen,
                {
                    "a": ("a", "import-a.log"),
                    "b": ("b", "import-b.log"),
                    "c": ("c", "import-c.log"),
                },
            )

    def test_parallel_stage_failure_aborts_siblings(self):
        import time

        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))

            def fail():
                raise RuntimeError("boom")

            def wait():
                for _ in range(100):
                    imp.check_cancel()
                    time.sleep(0.05)

            with self.assertRaisesRegex(RuntimeError, "boom"):
                imp.parallel_stages([("bad", fail), ("slow", wait)])

    def test_nested_parallel_failure_reports_real_error_and_aborts_outer(self):
        # map_data nests parallel_stages inside the outer map stage. An
        # inner failure must abort outer siblings and surface as itself,
        # not as the ImportCancelled an aborted sibling appends first,
        # and must not poison later work with a set abort event.
        import time

        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))
            imp.build = Path(temp) / "build"

            def wait():
                for _ in range(200):
                    imp.check_cancel()
                    time.sleep(0.02)

            def fail():
                raise RuntimeError("terrain boom")

            def map_branch():
                imp.parallel_stages(
                    [("inner-bad", fail), ("inner-slow", wait)]
                )

            with self.assertRaisesRegex(RuntimeError, "terrain boom"):
                imp.parallel_stages([("map", map_branch), ("sibling", wait)])
            imp.check_cancel()

    def test_parallel_group_failure_does_not_poison_other_groups(self):
        # Independent setup sections run their own parallel groups on
        # other threads; one group's failure must not cancel another
        # group's subprocesses through shared abort state.
        import time

        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))
            imp.build = Path(temp) / "build"
            outcomes = {}

            def fail():
                raise RuntimeError("terrain boom")

            def wait():
                for _ in range(50):
                    imp.check_cancel()
                    time.sleep(0.02)
                return "finished"

            def group(name, stages):
                try:
                    imp.parallel_stages(stages)
                    outcomes[name] = "finished"
                except BaseException as error:  # noqa: BLE001 - asserted below
                    outcomes[name] = error

            threads = [
                threading.Thread(
                    target=group,
                    args=("bad", [("bad", fail), ("bad-slow", wait)]),
                ),
                threading.Thread(
                    target=group,
                    args=("good", [("good-a", wait), ("good-b", wait)]),
                ),
            ]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join(timeout=30)
            self.assertIsInstance(outcomes["bad"], RuntimeError)
            self.assertEqual(outcomes["good"], "finished")
            imp.check_cancel()

    def test_parallel_collect_errors_lets_siblings_finish(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))
            imp.build = Path(temp) / "build"
            ended = []

            def fail():
                raise RuntimeError("branch boom")

            def finish():
                imp.check_cancel()
                ended.append("sibling")

            errors = imp.parallel_stages(
                [("bad", fail), ("good", finish)], collect_errors=True
            )
            self.assertEqual(ended, ["sibling"])
            self.assertIsInstance(errors["bad"], RuntimeError)
            self.assertNotIn("good", errors)

    def test_nested_parallel_workers_inherit_build_tree(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))
            imp.build = Path(temp) / "isolated-build"
            seen = {}

            def record(name):
                seen[name] = (imp.build, imp.log.name, imp.stage)

            def map_branch():
                imp.parallel_stages(
                    [
                        ("map-terrain", lambda: record("terrain")),
                        ("map-world", lambda: record("world")),
                    ]
                )

            imp.parallel_stages([("map", map_branch), ("other", lambda: None)])
            self.assertEqual(
                seen,
                {
                    "terrain": (imp.build, "import-map-terrain.log", "map-terrain"),
                    "world": (imp.build, "import-map-world.log", "map-world"),
                },
            )

    def test_user_cancel_outcome_wins_over_simultaneous_failure(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            imp = self.importer(root)
            cancel = root / "cancel"
            cancel.touch()
            imp.args = argparse.Namespace(cancel_file=cancel)

            def fail():
                raise RuntimeError("boom")

            def cancelled():
                raise module.ImportCancelled("cancelled")

            with self.assertRaises(module.ImportCancelled):
                imp.parallel_stages([("bad", fail), ("cancelled", cancelled)])


class MapDataTests(unittest.TestCase):
    """Terrain overlaps catalog/extras/materials after the decode head."""

    def importer(self, root, identity="subnautica"):
        imp = object.__new__(module.Importer)
        imp.scratch = root
        imp.build = root / "build"
        (imp.build / "data").mkdir(parents=True)
        (imp.build / "work").mkdir()
        imp.output = root / "output"
        imp.identity = identity
        imp.completed = 0
        imp.args = argparse.Namespace(cancel_file=None, terrain_resolution=1024)
        metadata = {
            "width": 1024,
            "height": 1024,
            "origin": [-2048, -3040, -2048],
            "types": [],
            "slot_biomes": {},
        }
        (imp.build / "data/metadata.json").write_text(json.dumps(metadata))
        (imp.build / "data/biomes.bin").write_bytes(bytes(1024 * 1024))
        return imp

    def test_terrain_overlaps_catalog_extras_and_materials(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))
            events = []
            # All four branches must be live at once; serial execution
            # would break the barrier instead of passing slowly.
            barrier = threading.Barrier(4)

            imp._world_decode = lambda: events.append("decode")

            def rasterize(metadata_snapshot=None):
                snapshot = json.loads(metadata_snapshot.read_text())
                events.append(("terrain", snapshot["types"], imp.build))
                barrier.wait(timeout=30)

            def catalog(world_features=False):
                barrier.wait(timeout=30)
                # Augment tools rewrite metadata while terrain runs.
                path = imp.build / "data/metadata.json"
                doc = json.loads(path.read_text())
                doc["types"].append({"id": "nested"})
                path.write_text(json.dumps(doc, indent=2) + "\n")
                events.append("catalog")
                if world_features:
                    events.append("features")

            imp.rasterize = rasterize
            imp._world_catalog = catalog
            imp.world_features = lambda: events.append("features")
            imp.spawn_area = lambda: (events.append("spawn"), barrier.wait(timeout=30))
            imp.aurora = lambda: events.append("aurora")
            imp.routes = lambda: events.append("routes")
            imp.terrain_colour_materials = lambda: (
                events.append("materials"),
                barrier.wait(timeout=30),
            )

            imp.map_data(textures=True)

            self.assertEqual(events[0], "decode")
            self.assertIn(("terrain", [], imp.build), events)
            for name in ("catalog", "spawn", "aurora", "routes", "materials"):
                self.assertIn(name, events)
            self.assertLess(events.index("catalog"), events.index("features"))
            # Snapshot stayed frozen; final metadata carries the catalog
            # additions in the exact serial (resize-reasserted) layout.
            snapshot = json.loads(
                (imp.build / "work/terrain-metadata.json").read_text()
            )
            self.assertEqual(snapshot["types"], [])
            final = (imp.build / "data/metadata.json").read_text()
            doc = json.loads(final)
            self.assertEqual(doc["types"], [{"id": "nested"}])
            self.assertEqual(doc["width"], 1024)
            self.assertEqual(final, json.dumps(doc) + "\n")

    def test_sampling_starts_at_terrain_finish_not_map_join(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp), identity="below-zero")
            imp._world_decode = lambda: None
            events = []
            sampled = threading.Event()
            imp.rasterize = lambda metadata_snapshot=None: events.append("terrain")

            def materials():
                events.append("materials")

            def catalog(world_features=False):
                # Catalog is still running when sampling happens; it
                # only finishes after sampling has started.
                if not sampled.wait(timeout=30):
                    raise AssertionError("sampling waited for the map join")
                events.append("catalog")

            def colours(data, materials_ready=False, metadata=None):
                self.assertTrue(materials_ready)
                self.assertEqual(metadata.name, "terrain-metadata.json")
                events.append("sampling")
                sampled.set()

            imp.terrain_colour_materials = materials
            imp._world_catalog = catalog
            imp.terrain_colours = colours
            self.assertTrue(imp.map_data(textures=True, sample=True)["sampled"])
            self.assertLess(events.index("terrain"), events.index("sampling"))
            self.assertLess(events.index("materials"), events.index("sampling"))
            self.assertLess(events.index("sampling"), events.index("catalog"))

    def test_below_zero_without_textures_runs_two_branches(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp), identity="below-zero")
            barrier = threading.Barrier(2)
            imp._world_decode = lambda: None
            imp.rasterize = lambda metadata_snapshot=None: barrier.wait(timeout=30)
            imp._world_catalog = lambda world_features=False: barrier.wait(timeout=30)
            imp.world_features = lambda: None
            imp.spawn_area = imp.aurora = imp.routes = lambda: self.fail(
                "Subnautica-only extras ran for Below Zero"
            )
            imp.terrain_colour_materials = lambda: self.fail(
                "materials ran without textures"
            )
            imp.map_data()

    def test_branch_failure_does_not_abort_sibling_branches(self):
        # Regression: a terrain helper failure discarded the finished
        # world catalog. Branches own disjoint outputs, so catalog
        # must finish and only the terrain branch reports failure.
        import time

        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp), identity="below-zero")
            imp._world_decode = lambda: None
            catalog_finished = []

            def rasterize(metadata_snapshot=None):
                raise RuntimeError("mesher failed")

            def catalog(world_features=False):
                path = imp.build / "data/metadata.json"
                path.write_text(json.dumps(json.loads(path.read_text()), indent=2))
                for _ in range(20):
                    imp.check_cancel()
                    time.sleep(0.02)
                catalog_finished.append(world_features)

            imp.rasterize = rasterize
            imp._world_catalog = catalog
            outcome = imp.map_data()
            self.assertEqual(catalog_finished, [True])
            self.assertIsInstance(
                outcome["failures"]["map-terrain"], RuntimeError
            )
            self.assertNotIn("map-world", outcome["failures"])
            # Catalog rewrote metadata, so the join resize re-asserted
            # the serial layout for publication.
            self.assertNotIn(
                '\n  "width"',
                (imp.build / "data/metadata.json").read_text(),
            )
            imp.check_cancel()

    def test_sampling_failure_keeps_terrain_branch_successful(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp), identity="below-zero")
            imp._world_decode = lambda: None
            imp.rasterize = lambda metadata_snapshot=None: None
            imp._world_catalog = lambda world_features=False: None
            imp.terrain_colour_materials = lambda: None

            def colours(data, materials_ready=False, metadata=None):
                raise RuntimeError("sampling failed")

            imp.terrain_colours = colours
            outcome = imp.map_data(textures=True, sample=True)
            self.assertFalse(outcome["sampled"])
            self.assertIn("terrain-colours", outcome["failures"])
            self.assertNotIn("map-terrain", outcome["failures"])


class IsolatedAddonAssetTests(unittest.TestCase):
    """Regression: parallel setup addons export into shared work caches.

    The isolated build tree symlinks reusable work directories (e.g.
    encyclopedia-textures) into the main build tree, so asset() saw a
    destination resolving outside the isolated work root and raised
    "Asset exports must use a dedicated import work subdirectory",
    aborting the whole setup import after the map section.
    """

    def test_asset_export_into_shared_work_symlink(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            imp = object.__new__(module.Importer)
            imp.scratch = root
            imp.args = argparse.Namespace(cancel_file=None)
            imp.completed = 0
            main = root / "build"
            (main / "work").mkdir(parents=True)
            imp.build = main

            class FakeCache:
                def cached(self, source, options):
                    return False

                def export(self, source, destination, options, stats=None):
                    destination.mkdir(parents=True)
                    (destination / "exported.txt").write_text("ok")

            imp._export_cache = FakeCache()
            source = root / "main.bundle"
            source.write_bytes(b"")

            def fake_addon(key, **kwargs):
                # Exactly what encyclopedia() does for its textures.
                imp.asset(source, imp.build / "work/encyclopedia-textures")

            imp.execute_addon = fake_addon
            # Production runs isolated addons on parallel_stages workers;
            # the main thread's build tree is the shared one.
            errors = []

            def run():
                try:
                    imp._addon_in_isolation("encyclopedia")
                except BaseException as error:  # noqa: BLE001
                    errors.append(error)

            worker = threading.Thread(target=run)
            worker.start()
            worker.join(timeout=30)
            self.assertEqual(errors, [])
            exported = main / "work/encyclopedia-textures/exported.txt"
            self.assertEqual(exported.read_text(), "ok")
            self.assertFalse((root / "build-encyclopedia").exists())

    def test_asset_export_outside_work_still_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            imp = object.__new__(module.Importer)
            imp.scratch = root
            imp.args = argparse.Namespace(cancel_file=None)
            imp.completed = 0
            (root / "build/work").mkdir(parents=True)
            imp.build = root / "build"
            source = root / "main.bundle"
            source.write_bytes(b"")
            with self.assertRaisesRegex(ValueError, "dedicated import work"):
                imp.asset(source, root / "elsewhere")
            with self.assertRaisesRegex(ValueError, "dedicated import work"):
                imp.asset(source, root / "build/work")


class SharedDumpOptionTests(unittest.TestCase):
    """Pin the export-cache sharing between stages (perf fix 3)."""

    def asset_options(self, method):
        import ast

        tree = ast.parse(MODULE.read_text(encoding="utf-8"))
        constants = {}
        for node in tree.body:
            if isinstance(node, ast.Assign) and len(node.targets) == 1:
                target = node.targets[0]
                if isinstance(target, ast.Name):
                    try:
                        constants[target.id] = ast.literal_eval(node.value)
                    except (ValueError, SyntaxError):
                        pass
        for node in ast.walk(tree):
            if isinstance(node, ast.FunctionDef) and node.name == method:
                calls = [
                    call
                    for call in ast.walk(node)
                    if isinstance(call, ast.Call)
                    and isinstance(call.func, ast.Attribute)
                    and call.func.attr == "asset"
                ]
                return [
                    [
                        arg.value
                        if isinstance(arg, ast.Constant)
                        else constants[arg.id]
                        for arg in call.args[2:]
                        if isinstance(arg, ast.Constant)
                        or (isinstance(arg, ast.Name) and arg.id in constants)
                    ]
                    for call in sorted(calls, key=lambda call: call.lineno)
                ]
        raise AssertionError(method)

    def test_events_and_planning_share_one_main_dump(self):
        events = self.asset_options("events")
        planning = self.asset_options("planning")
        # The Subnautica events dump and planning's main/essentials dump
        # must stay byte-identical so the export cache serves both.
        self.assertIn(planning[0], events)
        names = planning[0][planning[0].index("--filter-by-name") + 1]
        for required in (
            "GoalData",
            "StoryGoal",
            "OnGoalUnlockData",
            "PDAData",
            "Player",
            "WaterBiomeManager",
            "DayNightCycle",
        ):
            self.assertIn(required, names.split(","))

    def test_aurora_dump_is_narrowed_to_consumed_types(self):
        aurora = self.asset_options("aurora")[0]
        types = aurora[aurora.index("-t") + 1]
        self.assertEqual(
            set(types.split(",")),
            {"monoBehaviour", "gameObject", "transform", "meshFilter"},
        )


class SharedBundleOptionTests(unittest.TestCase):
    """Pin one cached export per shared bundle/type (workstream D)."""

    def options(self, method):
        return SharedDumpOptionTests.asset_options(self, method)

    def test_pda_consumers_share_events_planning_main_dump(self):
        planning = self.options("planning")[0]
        for method in ("encyclopedia", "_encyclopedia_prefabs", "_world_catalog"):
            self.assertIn(planning, self.options(method), method)

    def test_resources_consumers_share_union_filters(self):
        prepare = self.options("prepare_resources")
        self.assertIn(prepare[0], self.options("_encyclopedia_prefabs"))
        self.assertIn(prepare[1], self.options("recipes"))
        self.assertIn(prepare[1], self.options("field_guide"))
        self.assertIn(prepare[1], self.options("_encyclopedia_prefabs"))
class CatalogChainTests(unittest.TestCase):
    def test_prepare_stats_does_not_copy_dump_roots(self):
        # The poi/ion --load-all dumps stay where they were exported;
        # tech-info/capabilities/identifiers/encyclopedia search every
        # root instead of prepare_stats copying them into
        # capability-prefabs.
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            imp = module.Importer.__new__(module.Importer)
            imp.build = root / "build"
            (imp.build / "data").mkdir(parents=True)
            (imp.build / "work/poi-prefabs/wreck").mkdir(parents=True)
            (imp.build / "work/poi-prefabs/wreck/assets.xml").write_text("<x/>")
            (imp.build / "work/poi-prefabs/wreck/1.txt").write_text("dump")
            (imp.build / "data/metadata.json").write_text(
                json.dumps({"types": [{"prefab": "World/wreck.prefab"}]})
            )
            imp.bundles = root / "bundles"
            imp.bundles.mkdir()
            imp.game = root / "game"
            imp.args = argparse.Namespace(assetstudio=root / "AssetStudio.dll")
            calls = []
            imp.tool = lambda *args, **kwargs: calls.append(args)
            imp.prepare_stats()
            self.assertEqual(calls[0][0], "prepare_object_capabilities.py")
            self.assertFalse((imp.build / "work/capability-prefabs").exists())
            self.assertTrue((imp.build / "work/tech-bundles.json").is_file())


class CatalogConcurrencyTests(unittest.TestCase):
    def importer(self, root):
        imp = object.__new__(module.Importer)
        imp.scratch = root
        imp.build = root / "build"
        (imp.build / "data").mkdir(parents=True)
        (imp.build / "work").mkdir()
        imp.identity = "subnautica"
        imp.completed = 0
        imp.game = root / "game"
        imp.bundles = root / "bundles"
        imp.bundles.mkdir()
        imp.args = argparse.Namespace(
            cancel_file=None, assetstudio=root / "AssetStudio.dll"
        )
        types = [
            {"prefab": "World/Environment/ExplorableWreck_A.prefab"},
            {"prefab": "World/Databoxes/databox_1.prefab"},
            {"prefab": "World/PDAs/pda_1.prefab"},
            {"prefab": "World/Creatures/peeper.prefab"},
            {"prefab": "World/drillableTitanium.prefab"},
        ]
        (imp.build / "data/metadata.json").write_text(json.dumps({"types": types}))
        return imp

    def test_overlay_stems_mirror_prepare_overlay_sites(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))
            self.assertEqual(
                imp._overlay_dump_stems(),
                {
                    "explorablewreck_a",
                    "databox_1",
                    "pda_1",
                    "precursor_dgrabandonedbase_key",
                    "precursorkey_orange",
                },
            )

    def test_prepare_prefabs_overlaps_and_skips_overlay_stems(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))
            barrier = threading.Barrier(4)
            calls = []
            lock = threading.Lock()

            def tool(name, *args, **kwargs):
                with lock:
                    calls.append((name, args))
                barrier.wait(timeout=30)

            imp.tool = tool
            imp._tech_drillables = lambda: barrier.wait(timeout=30)
            imp.bundle = lambda prefix: Path(temp) / (prefix + "x.bundle")
            tablet = []
            imp.asset = lambda *args: tablet.append(args)
            imp.prepare_prefabs()
            names = {name for name, _ in calls}
            self.assertEqual(
                names,
                {
                    "prepare_overlay_sites.py",
                    "prepare_object_capabilities.py",
                    "prepare_ion_cubes.py",
                },
            )
            skip = next(
                args[args.index("--skip-stems") + 1]
                for name, args in calls
                if name == "prepare_object_capabilities.py"
            )
            self.assertIn("explorablewreck_a", skip.split(","))
            self.assertNotIn("peeper", skip.split(","))
            # Tablet export waits for the overlay branch (shared folder).
            self.assertEqual(len(tablet), 1)

    def test_world_catalog_ordering_and_tail_overlap(self):
        with tempfile.TemporaryDirectory() as temp:
            imp = self.importer(Path(temp))
            events = []
            lock = threading.Lock()
            tail = threading.Barrier(3)

            def record(name):
                with lock:
                    events.append(name)

            imp.step = lambda name: None
            imp.asset = lambda *args: record("scanner")
            imp.reference_main = lambda: Path(temp) / "main.bundle"
            imp.select_pda = lambda folder: None
            imp.prepare_prefabs = lambda: record("prefabs")

            def tool(name, *args, **kwargs):
                record(name)
                if name in (
                    "extract_object_capabilities.py",
                    "build_entity_identifiers.py",
                ):
                    tail.wait(timeout=30)

            imp.tool = tool
            imp.prepare_stats = lambda: record("prepare_stats")
            imp.world_features = lambda: (record("world_features"), tail.wait(timeout=30))
            imp._world_catalog(world_features=True)
            order = {name: events.index(name) for name in events}
            self.assertLess(order["extract_overlay_sites.py"], order["augment_object_catalog.py"])
            self.assertLess(order["augment_object_catalog.py"], order["prepare_stats"])
            self.assertLess(order["prepare_stats"], order["extract_tech_info.py"])
            self.assertLess(order["extract_tech_info.py"], order["augment_ion_cubes.py"])
            for name in (
                "extract_object_capabilities.py",
                "build_entity_identifiers.py",
                "world_features",
            ):
                self.assertLess(order["augment_ion_cubes.py"], order[name])
                self.assertLess(order[name], order["build_catalog.py"])


class TargetedStoryPrefabTests(unittest.TestCase):
    def test_selection_is_targeted_and_bounded(self):
        with tempfile.TemporaryDirectory() as root:
            bundles = Path(root)
            for name in [
                "precursorterminalwithteleporter.prefab_abc.bundle",
                "precursor_gun_teleporter_room.prefab_def.bundle",
                "story_trigger.prefab_ghi.bundle",
                "goal_object.prefab_jkl.bundle",
                "reefbak.prefab_mno.bundle",
                "terminal_texture.bundle",
            ]:
                (bundles / name).write_bytes(b"")
            selected = [
                path.name
                for path in module.targeted_story_prefab_bundles(bundles)
            ]
            self.assertEqual(
                selected,
                [
                    "goal_object.prefab_jkl.bundle",
                    "precursor_gun_teleporter_room.prefab_def.bundle",
                    "precursorterminalwithteleporter.prefab_abc.bundle",
                    "story_trigger.prefab_ghi.bundle",
                ],
            )


class ValidatorCapTests(unittest.TestCase):
    def test_capped_read_checks_stat_size_before_reading(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "huge.json"
            with path.open("wb") as stream:
                stream.truncate(1025)
            with self.assertRaisesRegex(ValueError, "Oversized test JSON"):
                module._read_capped(path, 1024, "test JSON")

    def test_capped_json_and_hash_stream_within_limit(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "small.json"
            path.write_text('{"ok": true}', encoding="utf-8")
            self.assertEqual(module._read_json_capped(path, 1024), {"ok": True})
            self.assertEqual(
                module._sha256_capped(path, 1024),
                hashlib.sha256(path.read_bytes()).hexdigest(),
            )
