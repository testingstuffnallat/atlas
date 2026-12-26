import os, sys, tempfile, unittest
from pathlib import Path
from unittest import mock
sys.path.insert(0, str(Path(__file__).parent))
from fs_utils import ensure_dir, exclusive_lock, resolve_path

class EnsureDirTests(unittest.TestCase):
    def test_creates_nested(self):
        with tempfile.TemporaryDirectory() as d:
            out = ensure_dir(Path(d)/"a"/"b", parents=True)
            self.assertTrue(out.is_dir())
    def test_exist_ok_and_strict(self):
        with tempfile.TemporaryDirectory() as d:
            ensure_dir(Path(d)/"a")
            ensure_dir(Path(d)/"a", exist_ok=True)
            with self.assertRaises(FileExistsError):
                ensure_dir(Path(d)/"a")
    def test_through_symlink_creates_in_target(self):
        with tempfile.TemporaryDirectory() as d:
            target = Path(d)/"target"; target.mkdir()
            link = Path(d)/"link"
            try:
                link.symlink_to(target, target_is_directory=True)
            except OSError:
                self.skipTest("symlinks unavailable")
            ensure_dir(link/"parsed-prefabs", exist_ok=True)
            self.assertTrue((target/"parsed-prefabs").is_dir())
            ensure_dir(link/"parsed-prefabs", exist_ok=True)
    def test_winerror183_existing_dir_tolerated(self):
        with tempfile.TemporaryDirectory() as d:
            existing = Path(d)/"a"; existing.mkdir()
            err = FileExistsError(17, "exists"); err.winerror = 183
            with mock.patch.object(Path, "mkdir", side_effect=err):
                # is_dir check short-circuits before mkdir
                self.assertEqual(ensure_dir(existing, exist_ok=True), resolve_path(existing))
    def test_winerror183_race_then_exists(self):
        with tempfile.TemporaryDirectory() as d:
            target = Path(d)/"a"
            real_mkdir = Path.mkdir
            calls = []
            def flaky(self, parents=False, exist_ok=False):
                calls.append(self)
                if len(calls) == 1:
                    real_mkdir(self, parents=parents, exist_ok=True)
                    err = FileExistsError(17, "exists"); err.winerror = 183
                    raise err
                return real_mkdir(self, parents=parents, exist_ok=exist_ok)
            with mock.patch.object(Path, "mkdir", flaky):
                ensure_dir(target, exist_ok=True)
            self.assertTrue(target.is_dir())
    def test_resolve_path_tail(self):
        with tempfile.TemporaryDirectory() as d:
            target = Path(d)/"target"; target.mkdir()
            link = Path(d)/"link"
            try:
                link.symlink_to(target, target_is_directory=True)
            except OSError:
                self.skipTest("symlinks unavailable")
            self.assertEqual(resolve_path(link/"x"/"y"), Path(os.path.realpath(target))/"x"/"y")
class ExclusiveLockTests(unittest.TestCase):
    def test_second_holder_is_rejected_and_release_frees_the_lock(self):
        with tempfile.TemporaryDirectory() as d:
            lock = Path(d)/"work.lock"
            with exclusive_lock(lock):
                with self.assertRaisesRegex(RuntimeError, "already using"):
                    with exclusive_lock(lock):
                        pass
            # Released with the handle, so a retry after a crash or
            # cancellation is never blocked by its predecessor.
            with exclusive_lock(lock):
                pass
    def test_held_lock_file_can_be_deleted(self):
        # Windows cleanup must not meet WinError 32 from a held lock.
        with tempfile.TemporaryDirectory() as d:
            lock = Path(d)/"work.lock"
            with exclusive_lock(lock):
                lock.unlink()
                self.assertFalse(lock.exists())
if __name__ == "__main__":
    unittest.main()
