import os
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))
import fs_ops as sections


class CleanupTests(unittest.TestCase):
    def test_success_cleanup_preserves_reusable_caches_and_removes_other_exports(self):
        with tempfile.TemporaryDirectory() as t:
            scratch = Path(t) / "data.import-work"
            build = scratch / "build"
            for name in [
                "work/encyclopedia-prefabs/bundle-cache/a",
                "work/encyclopedia-prefabs/parsed-prefabs/a.json",
                "work/encyclopedia-prefabs/views/temp.txt",
                "work/encyclopedia-textures/texture-batches/a",
                "work/terrain/large.obj",
                "work/asset-export-cache/abc/atlas-export-cache.json",
                "work/asset-export-cache/abc/1.txt",
                "work/model-cache/bundles/batch/complete.json",
                "data/encyclopedia-models/a.bin",
                "data/unrelated.png",
                "evidence/TechType.cs",
            ]:
                p = build / name
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_bytes(b"fixture")
            (scratch / "source-fingerprint.json").write_text("{}")
            sections.cleanup_import_work(scratch, build)
            self.assertFalse(
                (build / "work/encyclopedia-prefabs/bundle-cache").exists()
            )
            self.assertTrue(
                (build / "work/encyclopedia-prefabs/parsed-prefabs/a.json").is_file()
            )
            # Stale model previews from the removed feature are removed.
            self.assertFalse((build / "data/encyclopedia-models").exists())
            self.assertTrue((scratch / "source-fingerprint.json").is_file())
            self.assertFalse((build / "work/terrain").exists())
            self.assertFalse((build / "data/unrelated.png").exists())
            self.assertFalse((build / "evidence").exists())
            self.assertFalse((build / "work/encyclopedia-prefabs/views").exists())
            # Retained export/section caches make reimports cheap; they
            # must survive successful-import cleanup.
            self.assertTrue(
                (build / "work/asset-export-cache/abc/1.txt").is_file()
            )
            self.assertTrue(
                (build / "work/model-cache/bundles/batch/complete.json").is_file()
            )

    def test_cleanup_tolerates_missing_build_path(self):
        with tempfile.TemporaryDirectory() as t:
            scratch = Path(t) / "import-work"
            (scratch / "build/work/asset-export-cache").mkdir(parents=True)
            sections.cleanup_import_work(scratch, None)
            sections.cleanup_import_work(None, None)

    def test_context_close_never_masks_import_result(self):
        from lib.context import ImportContext

        with tempfile.TemporaryDirectory() as t:
            context = ImportContext({
                "game_id": "subnautica",
                "output": str(Path(t) / "data"),
                "scratch": str(Path(t) / "scratch"),
            })
            context.succeeded = True

            class BrokenImporter:
                def stop_monitor(self):
                    raise RuntimeError("monitor boom")

                def close(self):
                    raise RuntimeError("close boom")

            context._importer = BrokenImporter()
            context.close()
            self.assertIsNone(context._importer)


class SameFileTests(unittest.TestCase):
    def test_copy_file_skips_hardlinked_metadata(self):
        import os

        with tempfile.TemporaryDirectory() as t:
            published = Path(t) / "data"
            build = Path(t) / "data.import-work/build/data"
            published.mkdir()
            build.mkdir(parents=True)
            (build / "metadata.json").write_text('{"width": 2048}')
            # Hardlink finalisation: published file shares the build inode.
            os.link(build / "metadata.json", published / "metadata.json")
            # Seeding the next section copies published -> build; must not
            # raise SameFileError or truncate the shared file.
            sections.copy_file(
                published / "metadata.json", build / "metadata.json"
            )
            self.assertEqual(
                (build / "metadata.json").read_text(), '{"width": 2048}'
            )
            self.assertEqual(
                (published / "metadata.json").read_text(), '{"width": 2048}'
            )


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


    def test_remove_tree_unlinks_linked_dir_without_touching_target(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            target = root / "cache"
            target.mkdir()
            (target / "keep.bin").write_bytes(b"keep")
            isolated = root / "build-addon"
            (isolated / "work").mkdir(parents=True)
            sections.link_dir(target, isolated / "work/cache")
            (isolated / "work/local.bin").write_bytes(b"local")
            sections.remove_tree(isolated)
            self.assertFalse(isolated.exists())
            self.assertEqual((target / "keep.bin").read_bytes(), b"keep")


class UnlinkWithRetryTests(unittest.TestCase):
    def test_retries_transient_windows_sharing_violation(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "child.log"
            path.write_text("log")
            real_unlink = Path.unlink
            calls = []

            def flaky(self, missing_ok=False):
                calls.append(1)
                if len(calls) < 3:
                    raise PermissionError(32, "file in use")
                return real_unlink(self, missing_ok=missing_ok)

            with mock.patch.object(Path, "unlink", flaky):
                sections.unlink_with_retry(path, attempts=5, delay=0)
            self.assertEqual(len(calls), 3)
            self.assertFalse(path.exists())

    def test_persistent_lock_raises_instead_of_masking(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "child.log"
            path.write_text("log")
            with mock.patch.object(
                Path, "unlink", side_effect=PermissionError(32, "file in use")
            ):
                with self.assertRaises(PermissionError):
                    sections.unlink_with_retry(path, attempts=3, delay=0)
            self.assertTrue(path.exists())

    def test_missing_file_is_already_done(self):
        with tempfile.TemporaryDirectory() as temp:
            sections.unlink_with_retry(Path(temp) / "gone.log", delay=0)
