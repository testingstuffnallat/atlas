"""Publish subset/batch equivalence, activation and junction safety."""

import hashlib
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))
import data_sections as sections


def entry(payload):
    return {"bytes": len(payload), "sha256": hashlib.sha256(payload).hexdigest()}


class PublishSubsetTests(unittest.TestCase):
    def test_clone_excludes_profiles_and_hash_subset_matches_full_walk(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "data"
            (source / "mesh3d").mkdir(parents=True)
            (source / "map-imports/full").mkdir(parents=True)
            (source / "manifest.json").write_text("{}")
            (source / "keep.json").write_bytes(b"keep")
            (source / "mesh3d/tile.bin").write_bytes(b"tile")
            (source / "recipes.json").write_bytes(b"old")
            (source / "map-imports/full/tile.bin").write_bytes(b"profile")
            previous = {
                "keep.json": entry(b"keep"),
                "mesh3d/tile.bin": entry(b"tile"),
                "recipes.json": entry(b"old"),
            }
            ready = root / "ready"
            stats = {}
            cloned = sections.clone_unchanged(source, ready, stats=stats)
            self.assertFalse((ready / "map-imports").exists())
            self.assertEqual(stats["cloned_files"], 4)
            self.assertEqual(stats["cloned_copied"], 1)  # manifest copy only

            build = root / "build-data"
            build.mkdir()
            (build / "recipes.json").write_bytes(b"new recipes")
            known = sections.stage_owned(
                ready,
                [{"key": "crafting", "source": build, "owned": ["recipes.json"]}],
            )
            retained, missing = sections.retained_hashes(
                cloned, previous, ["recipes.json"]
            )
            self.assertEqual(missing, [])
            subset = sections.staged_hashes(
                ready,
                source,
                previous,
                known=known,
                retained=retained,
                owned=["recipes.json", *missing],
            )
            full = sections.staged_hashes(ready, source, previous)
            self.assertEqual(subset, full)
            self.assertEqual(subset["recipes.json"], entry(b"new recipes"))
            self.assertEqual((source / "recipes.json").read_bytes(), b"old")

    def test_retained_unknown_files_are_hashed_not_dropped(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "data"
            source.mkdir()
            (source / "manifest.json").write_text("{}")
            (source / "mystery.bin").write_bytes(b"mystery")
            ready = root / "ready"
            cloned = sections.clone_unchanged(source, ready)
            retained, missing = sections.retained_hashes(cloned, {}, [])
            self.assertEqual(missing, ["mystery.bin"])
            result = sections.staged_hashes(
                ready, source, {}, retained=retained, owned=missing
            )
            self.assertEqual(result, {"mystery.bin": entry(b"mystery")})

    def test_stage_owned_missing_output_fails_before_staging_anything(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            ready = root / "ready"
            ready.mkdir()
            (ready / "recipes.json").write_bytes(b"previous")
            build = root / "build"
            build.mkdir()
            (build / "recipes.json").write_bytes(b"new")
            with self.assertRaisesRegex(ValueError, "events: events.json"):
                sections.stage_owned(
                    ready,
                    [
                        {"key": "crafting", "source": build, "owned": ["recipes.json"]},
                        {"key": "events", "source": build, "owned": ["events.json"]},
                    ],
                )
            self.assertEqual((ready / "recipes.json").read_bytes(), b"previous")

    def test_copy_progress_reports_hardlink_fallback_bytes(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "source"
            source.mkdir()
            (source / "a.bin").write_bytes(b"alpha")
            stats = {}
            with mock.patch("os.link", side_effect=OSError("cross-device")):
                hashes = sections.copy_progress(
                    source, root / "ready", lambda f, n: None, stats=stats
                )
            self.assertEqual(hashes, {"a.bin": entry(b"alpha")})
            self.assertEqual(stats["copied"], 1)
            self.assertEqual(stats["copied_bytes"], 5)


class ActivationTests(unittest.TestCase):
    def test_profiles_rename_into_ready_and_backup_is_deferred(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            output = root / "data"
            (output / "map-imports/full").mkdir(parents=True)
            (output / "map-imports/full/tile.bin").write_bytes(b"profile")
            (output / "old.json").write_bytes(b"old")
            ready = root / "data.ready-x"
            ready.mkdir()
            (ready / "new.json").write_bytes(b"new")
            result = sections.activate_tree(ready, output, defer=False)
            self.assertTrue(result["profiles_moved"])
            self.assertEqual(
                (output / "map-imports/full/tile.bin").read_bytes(), b"profile"
            )
            self.assertEqual((output / "new.json").read_bytes(), b"new")
            self.assertFalse((output / "old.json").exists())
            self.assertEqual(list(root.glob("data.previous-*")), [])

    def test_mesh_depth_sidecar_preserved_and_not_cloned_or_hashed(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            output = root / "data"
            (output / "mesh-depth").mkdir(parents=True)
            (output / "mesh-depth/manifest.json").write_text("{}")
            (output / "old.json").write_bytes(b"old")
            ready = root / "ready"
            cloned = sections.clone_unchanged(output, ready)
            self.assertFalse((ready / "mesh-depth").exists())
            self.assertNotIn("mesh-depth/manifest.json", cloned)
            (ready / "new.json").write_bytes(b"new")
            sections.activate_tree(ready, output, defer=False)
            self.assertTrue((output / "mesh-depth/manifest.json").exists())
            hashes = sections.staged_hashes(output, output, {})
            self.assertNotIn("mesh-depth/manifest.json", hashes)

    def test_failed_swap_restores_dataset_and_profiles(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            output = root / "data"
            (output / "map-imports/full").mkdir(parents=True)
            (output / "map-imports/full/tile.bin").write_bytes(b"profile")
            (output / "old.json").write_bytes(b"old")
            missing_ready = root / "data.ready-missing"
            with self.assertRaises(OSError):
                sections.activate_tree(missing_ready, output, defer=False)
            self.assertEqual((output / "old.json").read_bytes(), b"old")
            self.assertEqual(
                (output / "map-imports/full/tile.bin").read_bytes(), b"profile"
            )

    def test_interrupted_activation_backup_is_restored_not_swept(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            backup = root / "data.previous"
            backup.mkdir()
            (backup / "only.json").write_bytes(b"only copy")
            self.assertEqual(sections.sweep_deferred(root, background=False), [])
            ready = root / "ready"
            ready.mkdir()
            (ready / "new.json").write_bytes(b"new")
            sections.activate_tree(ready, root / "data", defer=False)
            self.assertEqual((root / "data/new.json").read_bytes(), b"new")

    def test_backup_root_keeps_activation_inside_custom_folder(self):
        # Dataset and import work both live inside the chosen
        # folder; activation backups must not appear beside it.
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / "custom"
            output = root / "data"
            output.mkdir(parents=True)
            (output / "old.json").write_bytes(b"old")
            scratch = root / "import-work/subnautica"
            ready = scratch / "data.ready-x"
            ready.mkdir(parents=True)
            (ready / "new.json").write_bytes(b"new")
            sections.activate_tree(
                ready, output, defer=False, backup_root=scratch
            )
            self.assertEqual((output / "new.json").read_bytes(), b"new")
            self.assertEqual(
                sorted(entry.name for entry in root.iterdir()),
                ["data", "import-work"],
            )

    def test_deferred_trash_is_swept(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            trash = root / ".atlas-trash-old-1234"
            trash.mkdir()
            (trash / "a.bin").write_bytes(b"a")
            found = sections.sweep_deferred(root, background=False)
            self.assertEqual(found, [trash])
            self.assertFalse(trash.exists())


class LinkTests(unittest.TestCase):
    def test_windows_junction_fallback_when_symlink_fails(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "cache"
            source.mkdir()
            destination = root / "linked"
            commands = []

            def runner(command):
                commands.append(command)
                destination.mkdir()

            with mock.patch.object(
                Path, "symlink_to", side_effect=OSError("privilege")
            ):
                kind = sections.link_dir(
                    source, destination, runner=runner, platform="nt"
                )
            self.assertEqual(kind, "junction")
            self.assertEqual(commands[0][:4], ["cmd", "/c", "mklink", "/J"])
            self.assertEqual(commands[0][4], str(destination))
            self.assertEqual(commands[0][5], str(source))

    def test_remove_tree_ignore_errors_covers_scan_and_file_failures(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            folder = root / "folder"
            folder.mkdir()
            with mock.patch.object(
                os, "scandir", side_effect=PermissionError("denied")
            ):
                self.assertEqual(
                    sections.remove_tree(folder, ignore_errors=True), 0
                )
            file = root / "file.bin"
            file.write_bytes(b"data")
            with mock.patch.object(
                Path, "unlink", side_effect=PermissionError("locked")
            ):
                self.assertEqual(
                    sections.remove_tree(file, ignore_errors=True), 0
                )

    def test_deferred_cleanup_thread_never_raises(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            trash = root / "build-addon"
            trash.mkdir()
            (trash / "a.bin").write_bytes(b"a")
            messages = []

            class ImmediateThread:
                def __init__(self, target, name=None, daemon=None):
                    self.target = target
                    self.name = name

                def start(self):
                    self.target()

            with mock.patch("threading.Thread", ImmediateThread):
                with mock.patch.object(
                    sections,
                    "remove_tree",
                    side_effect=RuntimeError("cleanup boom"),
                ):
                    sections.defer_remove(trash, logger=messages.append)
            self.assertTrue(
                any("Deferred cleanup failed" in m for m in messages)
            )

    def test_deferred_cleanup_logger_failure_is_suppressed(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            trash = root / "build-addon"
            trash.mkdir()
            (trash / "a.bin").write_bytes(b"a")

            class ImmediateThread:
                def __init__(self, target, name=None, daemon=None):
                    self.target = target

                def start(self):
                    self.target()

            def broken_logger(message):
                raise BrokenPipeError("stdout closed")

            with mock.patch("threading.Thread", ImmediateThread):
                result = sections.defer_remove(trash, logger=broken_logger)
            self.assertIsNotNone(result)
            self.assertFalse(trash.exists())
            self.assertFalse(result.exists())

    def test_cleanup_and_sweep_do_not_race_active_deferred_deletion(self):
        # Activation puts the previous dataset trash inside scratch,
        # then cleanup prunes scratch immediately. The trash tree
        # must keep exactly one deleter: renaming it again, or
        # renaming scratch around it, races the background thread
        # and fails on Windows when entries are open or deleting.
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            scratch = root / "import-work/subnautica"
            build = scratch / "build"
            build.mkdir(parents=True)
            backup = scratch / "data.previous-1234abcd"
            backup.mkdir()
            (backup / "old.json").write_bytes(b"old")
            unrelated = scratch / "unrelated.bin"
            unrelated.write_bytes(b"junk")
            targets = []

            class DelayedThread:
                def __init__(self, target, name=None, daemon=None):
                    self.target = target

                def start(self):
                    targets.append(self.target)

            fake_threading = mock.Mock(
                Thread=DelayedThread, Lock=sections.threading.Lock
            )
            with mock.patch.object(sections, "threading", fake_threading):
                trash = sections.defer_remove(
                    backup, trash_root=scratch / ".atlas-trash"
                )
                self.assertEqual(trash.parent, scratch / ".atlas-trash")
                self.assertTrue(trash.exists())
                # Sweep and cleanup both leave the active trash and
                # its scratch ancestor in place.
                self.assertEqual(sections.sweep_deferred(scratch), [])
                sections.cleanup_import_work(scratch, build)
                self.assertTrue(scratch.exists())
                self.assertTrue(trash.exists())
                self.assertFalse(unrelated.exists())
            for target in targets:
                target()
            self.assertFalse(trash.exists())

    def test_backup_root_deferred_trash_uses_retained_trash_root(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / "custom"
            output = root / "data"
            output.mkdir(parents=True)
            (output / "old.json").write_bytes(b"old")
            scratch = root / "import-work/subnautica"
            ready = scratch / "data.ready-x"
            ready.mkdir(parents=True)
            (ready / "new.json").write_bytes(b"new")
            targets = []

            class DelayedThread:
                def __init__(self, target, name=None, daemon=None):
                    self.target = target

                def start(self):
                    targets.append(self.target)

            fake_threading = mock.Mock(
                Thread=DelayedThread, Lock=sections.threading.Lock
            )
            with mock.patch.object(sections, "threading", fake_threading):
                result = sections.activate_tree(
                    ready, output, backup_root=scratch
                )
            deferred = Path(result["deferred"])
            self.assertEqual(deferred.parent, scratch / ".atlas-trash")
            self.assertTrue(deferred.exists())
            for target in targets:
                target()
            self.assertFalse(deferred.exists())
            self.assertEqual((output / "new.json").read_bytes(), b"new")

    def test_remove_tree_unlinks_linked_dir_without_touching_target(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            target = root / "cache"
            target.mkdir()
            (target / "keep.bin").write_bytes(b"keep")
            isolated = root / "build-addon"
            (isolated / "work").mkdir(parents=True)
            os.symlink(target, isolated / "work/cache", target_is_directory=True)
            (isolated / "work/local.bin").write_bytes(b"local")
            sections.remove_tree(isolated)
            self.assertFalse(isolated.exists())
            self.assertEqual((target / "keep.bin").read_bytes(), b"keep")


if __name__ == "__main__":
    unittest.main()


class BatchPublishTests(unittest.TestCase):
    def importer(self, root):
        import argparse
        import importlib.util

        spec = importlib.util.spec_from_file_location(
            "import_game_publish", BASE / "import_game.py"
        )
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        imp = object.__new__(module.Importer)
        imp.output = root / "data"
        imp.build = root / "build"
        imp.scratch = root / "data.import-work"
        imp.game = root / "game"
        (imp.game / "Managed").mkdir(parents=True)
        (imp.game / "Managed/Assembly-CSharp.dll").write_bytes(b"assembly")
        world = imp.game / "StreamingAssets/SNUnmanagedData/Build18"
        world.mkdir(parents=True)
        (world / "biomeMap.bin").touch()
        imp.args = argparse.Namespace(keep_work=True, cancel_file=None)
        imp.identity = "subnautica"
        return imp

    def test_group_publishes_once_and_failure_retains_previous(self):
        import json

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            imp = self.importer(root)
            output = imp.output
            (output / "map-imports/full").mkdir(parents=True)
            (output / "map-imports/full/tile.bin").write_bytes(b"profile")
            (output / "keep.json").write_bytes(b"keep")
            (output / "manifest.json").write_text(
                json.dumps({"files": {"keep.json": entry(b"keep")}})
            )
            jobs = []
            for key, name, payload in [
                ("crafting", "recipes.json", b"recipes"),
                ("planning", "planning.json", b"planning"),
            ]:
                source = root / ("build-" + key) / "data"
                source.mkdir(parents=True)
                (source / name).write_bytes(payload)
                jobs.append(
                    dict(
                        key=key,
                        parts=[],
                        ids=set(),
                        owned=[name],
                        manifest={},
                        assembly="abc",
                        skip_textures=False,
                        source=source,
                    )
                )
            imp._publish_jobs(jobs)
            self.assertEqual((output / "recipes.json").read_bytes(), b"recipes")
            self.assertEqual((output / "planning.json").read_bytes(), b"planning")
            self.assertEqual(
                (output / "map-imports/full/tile.bin").read_bytes(), b"profile"
            )
            manifest = json.loads((output / "manifest.json").read_text())
            self.assertEqual(manifest["files"]["keep.json"], entry(b"keep"))
            self.assertEqual(manifest["files"]["recipes.json"], entry(b"recipes"))
            phases = [
                record["name"]
                for record in imp._timing().records
                if record["name"].startswith("Publish:")
            ]
            self.assertIn("Publish: checksums", phases)
            self.assertIn("Publish: activate", phases)

            jobs[0]["owned"] = ["missing.json"]
            with self.assertRaisesRegex(ValueError, "missing.json"):
                imp._publish_jobs(jobs)
            self.assertEqual((output / "recipes.json").read_bytes(), b"recipes")
