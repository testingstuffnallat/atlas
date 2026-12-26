"""Cache-key recipes: code closure, binaries, relative identities."""

import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cache_key


class CacheKeyTests(unittest.TestCase):
    def test_code_closure_follows_imports_literals_and_includes(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "helper.py").write_text("VALUE = 1\n")
            (root / "spawned.py").write_text("VALUE = 2\n")
            (root / "main.py").write_text(
                "import helper\nTOOL = 'spawned.py'\n"
            )
            (root / "mesh.h").write_text("#pragma once\n")
            (root / "mesh.cpp").write_text('#include "mesh.h"\nint main() {}\n')
            files, _ = cache_key.code_closure([root / "main.py", root / "mesh.cpp"])
            self.assertEqual(
                [path.name for path in files],
                ["helper.py", "main.py", "mesh.cpp", "mesh.h", "spawned.py"],
            )

    def test_code_closure_exclude_stops_the_whole_subtree(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "leaf.py").write_text("VALUE = 1\n")
            (root / "driver.py").write_text("import leaf\nTOOL = 'leaf.py'\n")
            (root / "main.py").write_text("import driver\n")
            files, _ = cache_key.code_closure(
                [root / "main.py"], exclude={"driver.py"}
            )
            self.assertEqual([path.name for path in files], ["main.py"])
            # Excluding an entry drops it too.
            files, _ = cache_key.code_closure(
                [root / "driver.py"], exclude={"driver.py"}
            )
            self.assertEqual(files, [])

    def test_code_digest_changes_only_with_closure(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "a.py").write_text("VALUE = 1\n")
            (root / "b.py").write_text("VALUE = 1\n")
            (root / "unrelated.py").write_text("VALUE = 1\n")
            before = cache_key.code_digest([root / "a.py"])
            (root / "unrelated.py").write_text("VALUE = 2\n")
            self.assertEqual(cache_key.code_digest([root / "a.py"]), before)
            (root / "a.py").write_text("VALUE = 2\n")
            self.assertNotEqual(cache_key.code_digest([root / "a.py"]), before)
            # A same-size edit with the mtime restored (coarse
            # timestamp granularity) still changes the digest: code
            # files are hashed by content, never by stat memo.
            stat = (root / "a.py").stat()
            value_two = cache_key.code_digest([root / "a.py"])
            (root / "a.py").write_text("VALUE = 3\n")
            os.utime(root / "a.py", ns=(stat.st_atime_ns, stat.st_mtime_ns))
            self.assertNotEqual(cache_key.code_digest([root / "a.py"]), value_two)
            # A missing entry is a distinct state, not a match.
            self.assertNotEqual(
                cache_key.code_digest([root / "gone.py"]), before
            )

    def test_binary_digest_covers_siblings_and_ignores_location(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            one, two = root / "one", root / "two"
            for folder in (one, two):
                folder.mkdir()
                (folder / "Tool.dll").write_bytes(b"main")
                (folder / "Lib.dll").write_bytes(b"lib")
                (folder / "Tool.deps.json").write_text("{}")
            self.assertEqual(
                cache_key.binary_digest(one / "Tool.dll"),
                cache_key.binary_digest(two / "Tool.dll"),
            )
            (two / "Lib.dll").write_bytes(b"lib2")
            self.assertNotEqual(
                cache_key.binary_digest(one / "Tool.dll"),
                cache_key.binary_digest(two / "Tool.dll"),
            )
            self.assertIsNone(cache_key.binary_digest(None))
            (two / "Lib.dll").write_bytes(b"lib")
            # Native libraries in subdirectories are part of the
            # binary identity too.
            for folder in (one, two):
                native = folder / "runtimes/osx-arm64/native"
                native.mkdir(parents=True)
                (native / "libnative.dylib").write_bytes(b"v1")
            self.assertEqual(
                cache_key.binary_digest(one / "Tool.dll"),
                cache_key.binary_digest(two / "Tool.dll"),
            )
            (two / "runtimes/osx-arm64/native/libnative.dylib").write_bytes(b"v2")
            self.assertNotEqual(
                cache_key.binary_digest(one / "Tool.dll"),
                cache_key.binary_digest(two / "Tool.dll"),
            )

    def test_file_digest_memo_catches_same_size_same_mtime_rewrite(self):
        # Regression (CI #352): memoising on size/mtime alone served
        # the stale digest when a same-size rewrite landed inside
        # the filesystem's timestamp granularity, so the cache key
        # did not change with the source contents.
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "source.bundle"
            path.write_bytes(b"a" * 4096)
            before = cache_key.file_digest(path)
            stat = path.stat()
            path.write_bytes(b"b" * 4096)
            os.utime(path, ns=(stat.st_atime_ns, stat.st_mtime_ns))
            self.assertNotEqual(cache_key.file_digest(path), before)
            # Binary digests ride on file_digest: same guarantee.
            folder = Path(temp) / "tool"
            folder.mkdir()
            (folder / "Tool.dll").write_bytes(b"main")
            library = folder / "Lib.dll"
            library.write_bytes(b"v1")
            binary_before = cache_key.binary_digest(folder / "Tool.dll")
            stat = library.stat()
            library.write_bytes(b"v2")
            os.utime(library, ns=(stat.st_atime_ns, stat.st_mtime_ns))
            self.assertNotEqual(
                cache_key.binary_digest(folder / "Tool.dll"), binary_before
            )

    def test_stat_identity_is_relative(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "resources.assets"
            path.write_bytes(b"data")
            identity = cache_key.stat_identity(path)
            self.assertEqual(identity[0], "resources.assets")
            self.assertNotIn(temp, str(identity))
            self.assertEqual(
                cache_key.stat_identity(Path(temp) / "gone.bin"),
                ["gone.bin", None, None, None],
            )

    def test_stat_identity_catches_same_size_same_mtime_rewrite(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "resources.assets"
            path.write_bytes(b"a" * 4096)
            before = cache_key.stat_identity(path)
            stat = path.stat()
            path.write_bytes(b"b" * 4096)
            os.utime(path, ns=(stat.st_atime_ns, stat.st_mtime_ns))
            after = cache_key.stat_identity(path)
            self.assertEqual(before[:3], after[:3], "size/mtime unchanged")
            self.assertNotEqual(before, after, "sampled hash must differ")

    def test_dotnet_identity_records_runtime_versions_not_path(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "shared/Microsoft.NETCore.App/8.0.0").mkdir(parents=True)
            (root / "dotnet").write_bytes(b"muxer")
            identity = cache_key.dotnet_identity(root / "dotnet")
            self.assertEqual(identity[0], "dotnet")
            self.assertIn(
                "shared/Microsoft.NETCore.App/8.0.0", identity[2]
            )
            self.assertNotIn(temp, str(identity))
            (root / "shared/Microsoft.NETCore.App/9.0.0").mkdir(parents=True)
            self.assertNotEqual(
                cache_key.dotnet_identity(root / "dotnet"), identity
            )


if __name__ == "__main__":
    unittest.main()
