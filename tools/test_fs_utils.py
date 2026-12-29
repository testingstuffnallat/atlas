import os, sys, tempfile, unittest
from pathlib import Path
from unittest import mock
sys.path.insert(0, str(Path(__file__).parent))
from fs_utils import ensure_dir, exclusive_lock, is_transient_child_failure, normalize_command, normalize_windows_path, resolve_path, run_child, validate_windows_handoff_path
import fs_utils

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
class WindowsPathTests(unittest.TestCase):
    def test_verbatim_drive_unc_and_device(self):
        self.assertEqual(str(normalize_windows_path(r"\\?\C:\Users\user\atlas-data")), r"C:\Users\user\atlas-data")
        self.assertEqual(str(normalize_windows_path(r"\\?\UNC\server\share\atlas")), r"\\server\share\atlas")
        self.assertEqual(str(normalize_windows_path(r"\\?\GLOBALROOT\Device\x")), r"\\?\GLOBALROOT\Device\x")
        self.assertEqual(normalize_command([r"\\?\C:\atlas\out", "--filter", "a/b"]), [r"C:\atlas\out", "--filter", "a/b"])
    def test_unsafe_handoff_rejected(self):
        with self.assertRaises(ValueError): validate_windows_handoff_path(r"C:\atlas-data.")
        with self.assertRaises(ValueError): validate_windows_handoff_path(r"C:\CON\atlas")
        with self.assertRaises(ValueError): validate_windows_handoff_path("C:\\" + "a" * 260)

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
class ChildRetryTests(unittest.TestCase):
    def test_only_transient_windows_startup_statuses_retry(self):
        self.assertTrue(is_transient_child_failure(returncode=-1073741502))  # 0xc0000142
        self.assertFalse(is_transient_child_failure(returncode=-1073741795))  # 0xc000007b invalid image
        self.assertFalse(is_transient_child_failure(returncode=1))
    def test_run_child_retries_dll_init_then_succeeds(self):
        class Fake:
            def __init__(self, code): self.returncode=code
            def communicate(self,input=None,timeout=None): return (None, None)
        processes=[Fake(-1073741502), Fake(0)]
        messages=[]
        with mock.patch.object(fs_utils, "popen_child", side_effect=processes):
            result=run_child(["dotnet","helper.dll"], retry_transient=True, logger=messages.append, sleep=lambda _: None)
        self.assertEqual(result.returncode,0)
        self.assertEqual(len(messages),1)
        self.assertIn("0xc0000142",messages[0])
    def test_run_child_translates_capture_output_and_input(self):
        class Fake:
            returncode=0
            def communicate(self, input=None, timeout=None):
                self.input=input; self.timeout=timeout; return ("out","err")
        fake=Fake()
        with mock.patch.object(fs_utils,"popen_child",return_value=fake) as popen:
            result=run_child(["helper"],capture_output=True,input="data",timeout=5)
        self.assertEqual((result.stdout,result.stderr),("out","err"))
        self.assertEqual(fake.input,"data")
        self.assertNotIn("capture_output",popen.call_args.kwargs)
    def test_run_child_does_not_retry_ordinary_failure(self):
        class Fake:
            returncode=1
            def communicate(self,input=None,timeout=None): return (None,None)
        with mock.patch.object(fs_utils,"popen_child",return_value=Fake()) as popen:
            result=run_child(["dotnet"],retry_transient=True,sleep=lambda _:None)
        self.assertEqual(result.returncode,1)
        self.assertEqual(popen.call_count,1)
if __name__ == "__main__":
    unittest.main()
