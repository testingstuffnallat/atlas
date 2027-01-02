"""Asset-free tests: fake layouts and cancellation never need copied game data."""

import argparse, hashlib, importlib.util, json, os, struct, subprocess, sys, tempfile, threading, unittest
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


    def test_wrong_game_layout_fails_before_tools(self):
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaises(ValueError):
                module.normalize_game(Path(temp))

    def test_legacy_cli_is_removed_and_keeps_existing_cache(self):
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
            # Legacy CLI modes were removed in format v2; imports run
            # through importer/orchestrator.py with a plan file.
            self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
            self.assertIn("orchestrator.py", result.stderr)
            self.assertEqual((output / "old.txt").read_text(), "keep")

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
            self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
            self.assertIn("orchestrator.py", result.stderr)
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
            imp.scratch = root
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


class AssetExportConfinementTests(unittest.TestCase):
    """Parallel branches export into shared work caches.

    A branch build tree may symlink reusable work directories (e.g.
    encyclopedia-textures) into the main build tree, so asset() must
    accept a destination resolving into either work root while still
    rejecting exports outside a dedicated work subdirectory.
    """

    def test_asset_export_into_shared_work_symlink(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            imp = object.__new__(module.Importer)
            imp.scratch = root
            imp.args = argparse.Namespace(cancel_file=None)
            imp.completed = 0
            imp.stage = "test"
            main = root / "build"
            (main / "work/encyclopedia-textures").mkdir(parents=True)
            imp.build = main
            isolated = root / "build-branch"
            (isolated / "work").mkdir(parents=True)
            module.fs_ops.link_dir(
                main / "work/encyclopedia-textures",
                isolated / "work/encyclopedia-textures",
            )

            class FakeCache:
                def cached(self, source, options):
                    return False

                def export(self, source, destination, options, stats=None):
                    destination.mkdir(parents=True)
                    (destination / "exported.txt").write_text("ok")

            imp._export_cache = FakeCache()
            source = root / "main.bundle"
            source.write_bytes(b"")

            errors = []

            def run():
                try:
                    imp.build = isolated
                    # Exactly what encyclopedia extraction does for
                    # its textures.
                    imp.asset(source, imp.build / "work/encyclopedia-textures")
                except BaseException as error:  # noqa: BLE001
                    errors.append(error)

            worker = threading.Thread(target=run)
            worker.start()
            worker.join(timeout=30)
            self.assertEqual(errors, [])
            exported = main / "work/encyclopedia-textures/exported.txt"
            self.assertEqual(exported.read_text(), "ok")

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


class SharedBundleOptionTests(unittest.TestCase):
    """Pin one cached export per shared bundle/type (workstream D)."""

    def options(self, method):
        return SharedDumpOptionTests.asset_options(self, method)


class CatalogChainTests(unittest.TestCase):
    def test_ion_placements_finalise_metadata_before_tech_info(self):
        # Regression: augment_ion_cubes appended the Ion cube
        # deposit type after extract_tech_info counted fragment
        # hosts, so hosts_total was permanently one short of the
        # final metadata type count and fragment coverage could
        # never complete (Transfuser stayed visible, badge stayed).
        # prepare_stats stays first (deposit already scannable via
        # ion-prefabs); placements must finalise metadata before
        # tech-info, and only the deposit by_entity patch may run
        # afterwards.
        import ast

        stages = (
            Path(__file__).resolve().parents[1] / "lib" / "stages.py"
        ).read_text(encoding="utf-8")
        tree = ast.parse(stages)
        chain = next(
            node
            for node in ast.walk(tree)
            if isinstance(node, ast.FunctionDef)
            and node.name == "_ensure_catalog_chain"
        )
        events = []
        for node in ast.walk(chain):
            if not isinstance(node, ast.Call):
                continue
            func = node.func
            if isinstance(func, ast.Attribute) and func.attr == "tool":
                name = node.args[0].value
                flags = [
                    arg.value
                    for arg in node.args[1:]
                    if isinstance(arg, ast.Constant)
                ]
                events.append((node.lineno, name, flags))
            elif isinstance(func, ast.Attribute) and func.attr == "prepare_stats":
                events.append((node.lineno, "prepare_stats", []))
        events.sort()
        order = [(name, tuple(flags)) for _, name, flags in events]
        placements = order.index(("augment_ion_cubes.py", ("--placements-only",)))
        prepare = order.index(("prepare_stats", ()))
        tech_info = order.index(("extract_tech_info.py", ()))
        patch = order.index(("augment_ion_cubes.py", ("--tech-info-only",)))
        self.assertLess(prepare, placements)
        self.assertLess(placements, tech_info)
        self.assertLess(tech_info, patch)

    def test_fragment_host_invariant_fails_loudly_on_mismatch(self):
        import importlib

        sys.path.insert(
            0, str(Path(__file__).resolve().parents[1])
        )
        stages = importlib.import_module("lib.stages")
        with tempfile.TemporaryDirectory() as temp:
            data = Path(temp)
            (data / "metadata.json").write_text(
                json.dumps({"types": [{}, {}]}), encoding="utf-8"
            )
            (data / "tech-info.json").write_text(
                json.dumps({"fragment_placements": {"hosts_total": 1}}),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "does not match"):
                stages._assert_fragment_hosts_match_metadata(data)
            (data / "tech-info.json").write_text(
                json.dumps({"fragment_placements": {"hosts_total": 2}}),
                encoding="utf-8",
            )
            stages._assert_fragment_hosts_match_metadata(data)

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


class NativeHelperTests(unittest.TestCase):
    def importer(self, rasterizers=None):
        importer = module.Importer.__new__(module.Importer)
        importer.rasterizers = {}
        importer.args = argparse.Namespace(rasterizers=rasterizers)
        return importer

    def test_missing_helper_fails_closed_naming_republish(self):
        with tempfile.TemporaryDirectory() as temp:
            importer = self.importer(Path(temp))
            with self.assertRaisesRegex(
                RuntimeError, "republish_helpers"
            ):
                importer.native_helper("raster_mesh_depth")
            with self.assertRaisesRegex(
                RuntimeError, "does not compile"
            ):
                self.importer(None).native_helper("build_small_caves")

    def test_configured_helper_is_returned(self):
        with tempfile.TemporaryDirectory() as temp:
            helper = Path(temp) / (
                "build_view_mesh.exe" if os.name == "nt" else "build_view_mesh"
            )
            helper.write_bytes(b"helper")
            importer = self.importer(Path(temp))
            self.assertEqual(
                importer.native_helper("build_view_mesh"),
                helper.resolve(),
            )

    def test_small_caves_script_requires_supplied_binary(self):
        script = (
            Path(__file__).resolve().parents[2]
            / "tools/build_small_caves.py"
        )
        source = script.read_text(encoding="utf-8")
        self.assertNotIn("clang++", source)
        self.assertIn("ATLAS_SMALL_CAVES_BINARY", source)
        self.assertIn("republish_helpers", source)

    def test_name_small_caves_copies_whole_local_import_closure(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            folder = root / "grids"
            folder.mkdir()
            (folder / "metadata.json").write_text("{}", encoding="utf-8")
            importer = self.importer(root)
            importer.build = Path(__file__).resolve().parents[2]
            importer.rasterizers = {"build_small_caves": root / "helper"}
            importer.native_helper = lambda name: importer.rasterizers[name]
            importer._set_env = lambda name, value: None
            importer.run = lambda command, label=None, cwd=None: None
            importer.name_small_caves(folder, root / "stage", "scanner-4m")
            copied = {
                path.name
                for path in (root / "stage/small-caves-scanner-4m/tools").iterdir()
            }
            self.assertTrue(
                {
                    "build_small_caves.py",
                    "fs_utils.py",
                    "game_profile.py",
                    "game_world.py",
                }.issubset(copied)
            )

    def test_child_failure_detail_names_missing_module(self):
        tail = """Traceback (most recent call last):
  File "C:\\Atlas\\tools\\build_small_caves.py", line 7, in <module>
    from fs_utils import run_child
ModuleNotFoundError: No module named 'fs_utils'
"""
        self.assertEqual(
            module.child_failure_detail(tail),
            "ModuleNotFoundError: No module named 'fs_utils'",
        )

    def test_child_failure_detail_names_argparse_error(self):
        tail = (
            "usage: extract_field_guide.py [-h] [--only ONLY]\n"
            "extract_field_guide.py: error: unrecognized arguments: --work /tmp\n"
        )
        self.assertIn(
            "unrecognized arguments: --work",
            module.child_failure_detail(tail),
        )

    def test_child_failure_detail_survives_parallel_log_noise(self):
        text = (
            "Traceback (most recent call last):\n"
            '  File "tools/extract_save_floorplans.py", line 1080, in decks\n'
            "ValueError: Expected one Cyclops room trigger BoxCollider "
            "at FX/FireSpawnPoints/LowerSeamothRoom; found 0\n"
            + "Importing Full Terrain: 2,058 / 5,416\n" * 5000
        )
        self.assertEqual(
            module.child_failure_detail(text),
            "ValueError: Expected one Cyclops room trigger BoxCollider "
            "at FX/FireSpawnPoints/LowerSeamothRoom; found 0",
        )
