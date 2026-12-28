import hashlib
import importlib.util
import io
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest import mock
import os
import subprocess
import zipfile

BASE = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("bootstrap", BASE / "bootstrap_tools.py")
b = importlib.util.module_from_spec(spec)
spec.loader.exec_module(b)


class BootstrapTests(unittest.TestCase):
    @unittest.skipIf(os.name == "nt", "Unix symlink regression")
    def test_private_environment_repairs_a_moved_application_interpreter(self):
        with tempfile.TemporaryDirectory() as t:
            cache = Path(t)
            executable = cache / "python-env/bin/python"
            executable.parent.mkdir(parents=True)
            executable.symlink_to(cache / "old-removed-app/python")
            installed = False
            real_run = b.run

            def run(command, *args, **kwargs):
                nonlocal installed
                if "venv" in command:
                    return real_run(command, *args, **kwargs)
                installed = True
                return ""

            with (
                mock.patch.object(
                    b, "python_ready", side_effect=lambda python: installed
                ),
                mock.patch.object(b, "run", side_effect=run),
            ):
                selected = b.prepare_python(sys.executable, cache, True, b.Reporter())
            result = subprocess.run(
                [selected, "-c", 'print("repaired")'], text=True, capture_output=True
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), "repaired")

    def test_store_python_alias_is_rejected_without_running_it(self):
        with mock.patch.object(b.subprocess, "run") as run:
            with self.assertRaisesRegex(b.SetupError, "Microsoft Store"):
                b.check_python_base(
                    r"C:\Users\x\AppData\Local\Microsoft\WindowsApps\python.exe"
                )
        run.assert_not_called()

    def test_corrupt_cached_archive_is_detected(self):
        with tempfile.TemporaryDirectory() as t:
            p = Path(t) / "tool.zip"
            p.write_bytes(b"wrong")
            entry = {"sha256": hashlib.sha256(b"right").hexdigest()}
            self.assertFalse(b.hash_matches(p, entry))
            p.write_bytes(b"right")
            self.assertTrue(b.hash_matches(p, entry))

    def test_archive_paths_and_links_cannot_escape(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            archive = root / "unsafe.zip"
            with zipfile.ZipFile(archive, "w") as z:
                z.writestr("../outside", "bad")
            with self.assertRaises(b.SetupError):
                b.unpack(archive, root / "output", b.Reporter())
            with tarfile.open(root / "unsafe.tar", "w") as z:
                m = tarfile.TarInfo("escape")
                m.type = tarfile.SYMTYPE
                m.linkname = "../../outside"
                z.addfile(m)
            with self.assertRaises(b.SetupError):
                b.unpack(root / "unsafe.tar", root / "output2", b.Reporter())
            self.assertFalse((root / "outside").exists())


    def test_windows_unsafe_archive_names_are_rejected(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            for index, name in enumerate(
                ["CON", "aux.txt", "COM1", "lpt9.dll", "name.", "name ", "a<b", "a|b"]
            ):
                archive = root / f"unsafe{index}.zip"
                with zipfile.ZipFile(archive, "w") as z:
                    z.writestr(name, "bad")
                with self.assertRaises(b.SetupError, msg=name):
                    b.unpack(archive, root / f"out{index}", b.Reporter())
            archive = root / "collide.zip"
            with zipfile.ZipFile(archive, "w") as z:
                z.writestr("Tool.dll", "one")
                z.writestr("tool.dll", "two")
            with self.assertRaises(b.SetupError):
                b.unpack(archive, root / "collide-out", b.Reporter())

    def test_swap_directory_keeps_old_tree_until_new_lands(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            target = root / "tools"
            target.mkdir()
            (target / "old.txt").write_text("old")
            staging = root / "tools.installing"
            staging.mkdir()
            (staging / "new.txt").write_text("new")
            b.swap_directory(staging, target)
            self.assertEqual((target / "new.txt").read_text(), "new")
            self.assertFalse((target / "old.txt").exists())
            self.assertFalse((root / "tools.previous").exists())
            # A failed swap restores the previous tree.
            staging.mkdir()
            (staging / "newer.txt").write_text("newer")
            real_replace = Path.replace

            def failing_replace(self, other):
                if self == staging:
                    raise PermissionError("locked")
                return real_replace(self, other)

            with (
                mock.patch.object(Path, "replace", failing_replace),
                mock.patch.object(b.time, "sleep", lambda _: None),
            ):
                with self.assertRaises(PermissionError):
                    b.swap_directory(staging, target)
            self.assertEqual((target / "new.txt").read_text(), "new")

    def test_cancellation_prevents_tool_work(self):
        with tempfile.TemporaryDirectory() as t:
            flag = Path(t) / "cancel"
            flag.touch()
            with self.assertRaises(b.Cancelled):
                b.Reporter(cancel_file=flag).check()

    def test_download_host_allowlist(self):
        b.check_url(
            "https://github.com/aelurum/AssetStudioMod/releases/download/v0.19.0/file.zip"
        )
        for url in [
            "http://github.com/tool",
            "https://github.com.evil.example/tool",
            "file:///etc/passwd",
        ]:
            with self.assertRaises(b.SetupError):
                b.check_url(url)

    def test_official_catalog_is_version_and_hash_pinned(self):
        self.assertEqual(b.CATALOG["assetstudio"]["version"], "0.19.0")
        self.assertEqual(len(b.CATALOG["assetstudio"]["sha256"]), 64)
        for entry in b.CATALOG["dotnet"]["runtimes"].values():
            self.assertEqual(len(entry["sha512"]), 128)
        for entry in b.CATALOG["python"]["runtimes"].values():
            self.assertEqual(len(entry["sha256"]), 64)


class ExtractionSecurityTests(unittest.TestCase):
    def test_zip_and_tar_enforce_total_unpacked_bytes(self):
        for kind in ("zip", "tar"):
            with tempfile.TemporaryDirectory() as t:
                root = Path(t)
                archive = root / ("input." + kind)
                if kind == "zip":
                    with zipfile.ZipFile(archive, "w") as writer:
                        writer.writestr("a", b"123456")
                        writer.writestr("b", b"123456")
                else:
                    with tarfile.open(archive, "w") as writer:
                        for name in ("a", "b"):
                            member = tarfile.TarInfo(name)
                            member.size = 6
                            writer.addfile(member, io.BytesIO(b"123456"))
                with mock.patch.object(b, "MAX_UNPACK_BYTES", 10):
                    with self.assertRaisesRegex(b.SetupError, "size limit"):
                        b.unpack(archive, root / "out", b.Reporter())
                self.assertFalse((root / "out/b").exists())

    def test_member_count_is_bounded_even_for_empty_files(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            archive = root / "many.zip"
            with zipfile.ZipFile(archive, "w") as writer:
                for name in ("a", "b", "c"):
                    writer.writestr(name, b"")
            with mock.patch.object(b, "MAX_ARCHIVE_MEMBERS", 2):
                with self.assertRaises(b.SetupError):
                    b.unpack(archive, root / "out", b.Reporter())

    def test_tar_uses_data_filter_and_allows_safe_runtime_symlink(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            archive = root / "runtime.tar"
            with tarfile.open(archive, "w") as writer:
                member = tarfile.TarInfo("bin/python")
                member.size = 1
                member.mode = 0o777
                writer.addfile(member, io.BytesIO(b"x"))
                if os.name != "nt":
                    link = tarfile.TarInfo("bin/python3")
                    link.type = tarfile.SYMTYPE
                    link.linkname = "python"
                    writer.addfile(link)
            original = tarfile.TarFile.extract
            with mock.patch.object(
                tarfile.TarFile, "extract", autospec=True, side_effect=original
            ) as extract:
                b.unpack(archive, root / "out", b.Reporter())
                self.assertTrue(
                    all(
                        call.kwargs["filter"] == "data"
                        for call in extract.call_args_list
                    )
                )
            if os.name != "nt":
                self.assertEqual((root / "out/bin/python3").read_bytes(), b"x")
                self.assertEqual((root / "out/bin/python").stat().st_mode & 0o022, 0)

    def test_pip_uses_checked_in_hashes(self):
        with tempfile.TemporaryDirectory() as t:
            calls = []

            def fake_run(command, *a, **k):
                calls.append(command)
                # The staging venv directory is swapped into place afterwards.
                (Path(t) / "python-env.installing").mkdir(exist_ok=True)

            with (
                mock.patch.object(b, "python_ready", side_effect=[False, False, True]),
                mock.patch.object(b, "run", side_effect=fake_run),
            ):
                b.prepare_python(sys.executable, Path(t), True, b.Reporter())
            command = calls[-1]
            for option in (
                "--require-hashes",
                "--isolated",
                "--only-binary=:all:",
                "--no-deps",
            ):
                self.assertIn(option, command)
            self.assertTrue(command[-1].endswith("python-requirements.lock"))

    def test_action_references_are_commit_pinned(self):
        import re

        text = "".join(
            (BASE.parent / ".github/workflows" / name).read_text()
            for name in ("release.yml", "tests.yml")
        )
        # The reusable-workflow call is a local path, not an action ref.
        refs = [
            ref
            for ref in re.findall(r"uses: ([^\s]+)", text)
            if not ref.startswith("./")
        ]
        self.assertTrue(refs)
        self.assertTrue(all(re.fullmatch(r"[^@]+@[0-9a-f]{40}", ref) for ref in refs))



class CompilerDiscoveryTests(unittest.TestCase):
    def fake_vs_install(self, root):
        install = Path(root) / "VS2022"
        cl = install / "VC/Tools/MSVC/14.40.33807/bin/Hostx64/x64/cl.exe"
        cl.parent.mkdir(parents=True)
        cl.write_bytes(b"MZ")
        bat = install / "VC/Auxiliary/Build/vcvarsall.bat"
        bat.parent.mkdir(parents=True)
        bat.write_text("@echo off")
        return install, cl

    def test_path_compiler_wins(self):
        compiler, overlay = b.find_cpp_compiler(
            system="Windows",
            env={},
            which=lambda name: "/usr/bin/clang++" if name == "clang++" else None,
            probe=lambda compiler: True,
        )
        self.assertEqual(compiler, "/usr/bin/clang++")
        self.assertEqual(overlay, {})

    def test_vswhere_msvc_with_vcvars_environment(self):
        with tempfile.TemporaryDirectory() as t:
            install, cl = self.fake_vs_install(t)
            vswhere = (
                Path(t)
                / "Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe"
            )
            vswhere.parent.mkdir(parents=True)
            vswhere.write_bytes(b"MZ")
            calls = []

            def runner(command, **kwargs):
                calls.append(command)
                if "vswhere" in command[0]:
                    return subprocess.CompletedProcess(
                        command, 0, stdout=str(install) + "\r\n"
                    )
                return subprocess.CompletedProcess(
                    command,
                    0,
                    stdout="INCLUDE=C:\\VS\\include\r\nLIB=C:\\VS\\lib\r\nPATH=C:\\VS\\bin\r\n",
                )

            compiler, overlay = b.find_cpp_compiler(
                system="Windows",
                env={"ProgramFiles(x86)": str(Path(t) / "Program Files (x86)")},
                which=lambda name: None,
                runner=runner,
            )
            self.assertEqual(compiler, str(cl))
            self.assertEqual(overlay["INCLUDE"], "C:\\VS\\include")
            self.assertEqual(overlay["LIB"], "C:\\VS\\lib")
            self.assertTrue(any("vcvarsall" in str(c) for c in calls))

    def test_known_vs_root_and_sdk_environment_fallback(self):
        with tempfile.TemporaryDirectory() as t:
            program_files = Path(t) / "Program Files"
            install = program_files / "Microsoft Visual Studio/2022/BuildTools"
            cl = install / "VC/Tools/MSVC/14.39.33519/bin/Hostx64/x64/cl.exe"
            cl.parent.mkdir(parents=True)
            cl.write_bytes(b"MZ")
            (install / "VC/Tools/MSVC/14.39.33519/include").mkdir(parents=True)
            (install / "VC/Tools/MSVC/14.39.33519/lib/x64").mkdir(parents=True)
            kits = Path(t) / "Program Files (x86)/Windows Kits/10"
            (kits / "Include/10.0.22621.0/ucrt").mkdir(parents=True)
            (kits / "Include/10.0.22621.0/um").mkdir(parents=True)
            (kits / "Lib/10.0.22621.0/ucrt/x64").mkdir(parents=True)
            (kits / "Lib/10.0.22621.0/um/x64").mkdir(parents=True)
            # No vcvarsall.bat: INCLUDE/LIB are constructed instead.
            compiler, overlay = b.find_cpp_compiler(
                system="Windows",
                env={
                    "ProgramFiles": str(program_files),
                    "ProgramFiles(x86)": str(Path(t) / "Program Files (x86)"),
                },
                which=lambda name: None,
                runner=lambda *a, **k: (_ for _ in ()).throw(OSError("no cmd")),
            )
            self.assertEqual(compiler, str(cl))
            self.assertIn("ucrt", overlay["INCLUDE"])
            self.assertIn("um", overlay["LIB"])

    def test_no_compiler_and_platform_hints(self):
        compiler, overlay = b.find_cpp_compiler(
            system="Windows", env={}, which=lambda name: None
        )
        self.assertIsNone(compiler)
        self.assertEqual(overlay, {})
        self.assertIn("Visual Studio Build Tools", b.compiler_hint("Windows"))
        self.assertNotIn("Xcode", b.compiler_hint("Windows"))
        self.assertIn("Xcode", b.compiler_hint("Darwin"))

    def test_parse_helpers(self):
        self.assertEqual(
            b.parse_vswhere_output('"C:\\VS\\2022"\r\n'), "C:\\VS\\2022"
        )
        self.assertIsNone(b.parse_vswhere_output(""))
        env = b.parse_set_output("A=1\r\nB=x=y\r\nnot a pair\r\n")
        self.assertEqual(env, {"A": "1", "B": "x=y"})

if __name__ == "__main__":
    unittest.main()


class TerrainProbeTests(unittest.TestCase):
    def source_root(self, t):
        root = Path(t) / "atlas"
        (root / "importer/TerrainProbe").mkdir(parents=True)
        (root / "importer/TerrainProbe/TerrainProbe.csproj").write_text("<Project/>")
        return root

    def archive(self, t, names=None):
        path = Path(t) / "Atlas-TerrainProbe.zip"
        with zipfile.ZipFile(path, "w") as z:
            # Directory entries (as produced by zipping a folder) are not files.
            z.writestr("below-zero/", "")
            for name in names or sorted(b.TERRAIN_PROBE_FILES):
                z.writestr(name, b"helper")
        return path

    def test_source_build_downloads_both_variants(self):
        with tempfile.TemporaryDirectory() as t:
            root = self.source_root(t)
            archive = self.archive(t)
            seen = {}

            def fake_download(entry, cache, reporter):
                seen.update(entry)
                return archive

            with mock.patch.object(b, "download", fake_download):
                terrain = b.ensure_terrain_probe(
                    root, Path(t) / "cache", True, b.Reporter()
                )
            self.assertEqual(
                terrain, Path(t) / "cache/terrain-probe/TerrainProbe.dll"
            )
            self.assertTrue(
                (terrain.parent / "below-zero/TerrainProbe.dll").is_file()
            )
            self.assertIn("atlas-build-tools-v3", seen["url"])
            self.assertEqual(len(seen["sha256"]), 64)

    def test_missing_explicit_packaged_path_falls_through_to_download(self):
        # Regression: the app always passes <root>/terrain-probe/TerrainProbe.dll
        # explicitly. In a source checkout that file does not exist, and
        # ensure_terrain_probe used to return None instead of downloading,
        # so the import ran for minutes then failed on terrain colours.
        with tempfile.TemporaryDirectory() as t:
            root = self.source_root(t)
            archive = self.archive(t)
            with mock.patch.object(b, "download", return_value=archive):
                terrain = b.ensure_terrain_probe(
                    root,
                    Path(t) / "cache",
                    True,
                    b.Reporter(),
                    explicit=root / "terrain-probe/TerrainProbe.dll",
                )
            self.assertEqual(
                terrain, Path(t) / "cache/terrain-probe/TerrainProbe.dll"
            )
            self.assertTrue(
                (terrain.parent / "below-zero/TerrainProbe.dll").is_file()
            )

    def test_source_build_without_downloads_errors_clearly(self):
        with tempfile.TemporaryDirectory() as t:
            root = self.source_root(t)
            with self.assertRaisesRegex(b.SetupError, "Enable verified tool downloads"):
                b.ensure_terrain_probe(root, Path(t), False, b.Reporter())

    def test_unexpected_archive_contents_rejected(self):
        with tempfile.TemporaryDirectory() as t:
            root = self.source_root(t)
            archive = self.archive(t, ["TerrainProbe.dll", "evil.dll"])
            with mock.patch.object(b, "download", return_value=archive):
                with self.assertRaisesRegex(b.SetupError, "Unexpected contents"):
                    b.ensure_terrain_probe(root, Path(t), True, b.Reporter())

    def test_existing_published_variants_skip_download(self):
        with tempfile.TemporaryDirectory() as t:
            root = self.source_root(t)
            for relative in b.TERRAIN_PROBE_FILES:
                path = root / "importer/TerrainProbe/published" / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b"helper")
            with mock.patch.object(b, "download", side_effect=AssertionError):
                terrain = b.ensure_terrain_probe(root, Path(t), False, b.Reporter())
            self.assertTrue(terrain.is_file())


class TimingTests(unittest.TestCase):
    def test_format_duration(self):
        self.assertEqual(b.format_duration(0.42), "0.4s")
        self.assertEqual(b.format_duration(192), "3m 12s")
        self.assertEqual(b.format_duration(3840), "1h 04m")

    def test_reporter_events_carry_elapsed_and_stay_json(self):
        import contextlib, json

        reporter = b.Reporter(json_output=True)
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            reporter.emit("tools", "Checking local extraction tools")
        event = json.loads(output.getvalue())
        self.assertEqual(event["message"], "Checking local extraction tools")
        self.assertIn("elapsed_seconds", event)

    def test_cached_download_is_marked(self):
        import contextlib, hashlib

        with tempfile.TemporaryDirectory() as t:
            cache = Path(t)
            payload = b"tool-bytes"
            (cache / "tool.zip").write_bytes(payload)
            entry = {
                "url": "https://github.com/example/tool.zip",
                "filename": "tool.zip",
                "sha256": hashlib.sha256(payload).hexdigest(),
            }
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                result = b.download(entry, cache, b.Reporter())
            self.assertEqual(result, cache / "tool.zip")
            self.assertIn("Reusing cached download tool.zip", output.getvalue())


class HelperStalenessTests(unittest.TestCase):
    def test_missing_helper_needs_build(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            self.assertTrue(
                b.helper_needs_build(root / "bin/helper", root / "tools/helper.cpp")
            )

    def test_packaged_helper_without_source_is_trusted(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            helper = root / "helper"
            helper.write_bytes(b"prebuilt")
            self.assertFalse(
                b.helper_needs_build(helper, root / "tools/helper.cpp")
            )

    def test_helper_older_than_source_is_rebuilt(self):
        # Regression: bin/build_view_mesh survived a pull that added
        # --threads and rejected it mid-import ("Unknown mesh option").
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            helper = root / "build_view_mesh"
            source = root / "build_view_mesh.cpp"
            helper.write_bytes(b"old")
            source.write_text("// new option", encoding="utf-8")
            os.utime(helper, (1000, 1000))
            os.utime(source, (2000, 2000))
            self.assertTrue(b.helper_needs_build(helper, source))
            os.utime(helper, (3000, 3000))
            self.assertFalse(b.helper_needs_build(helper, source))
            # A shared header newer than the helper also needs a rebuild.
            header = root / "terrain_mesh_io.h"
            header.write_text("// shared", encoding="utf-8")
            os.utime(header, (4000, 4000))
            self.assertTrue(b.helper_needs_build(helper, source))


class StaleHelperTests(unittest.TestCase):
    def test_stamp_detects_source_change_despite_mtimes(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            source = root / "Program.cs"
            source.write_text("v1")
            published = root / "published"
            published.mkdir()
            helper = published / "Helper.dll"
            helper.write_bytes(b"dll")
            b.write_helper_stamp(published, [source])
            self.assertFalse(b.helper_stale([helper], [source]))
            source.write_text("v2")
            # Even with the helper touched newer, the stamp wins.
            os.utime(helper, (source.stat().st_atime + 100,) * 2)
            self.assertTrue(b.helper_stale([helper], [source]))

    def test_mtime_fallback_without_stamp(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            source = root / "Program.cs"
            source.write_text("v1")
            helper = root / "Helper.dll"
            helper.write_bytes(b"dll")
            os.utime(helper, (1000, 1000))
            os.utime(source, (2000, 2000))
            self.assertTrue(b.helper_stale([helper], [source]))
            os.utime(helper, (3000, 3000))
            self.assertFalse(b.helper_stale([helper], [source]))
            # No source (packaged layout): shipped helper is trusted.
            self.assertFalse(b.helper_stale([helper], []))

    def test_stale_published_terrain_probe_is_not_reused(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t) / "atlas"
            (root / "importer/TerrainProbe").mkdir(parents=True)
            (root / "importer/TerrainProbe/TerrainProbe.csproj").write_text(
                "<Project/>"
            )
            for relative in b.TERRAIN_PROBE_FILES:
                path = root / "importer/TerrainProbe/published" / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b"old helper")
                os.utime(path, (1000, 1000))
            source = root / "importer/TerrainProbe/Program.cs"
            source.write_text("// newer source")
            os.utime(source, (2000, 2000))
            with self.assertRaisesRegex(b.SetupError, "republish_terrain_probe"):
                b.ensure_terrain_probe(root, Path(t) / "cache", False, b.Reporter())

    def test_stale_packaged_schema_probe_is_not_reused(self):
        # A schema-probe/ helper left in a checkout across a pull was
        # trusted on existence alone, so imports kept producing
        # console-command evidence in the older format (no allowed
        # values) after the source moved on.
        with tempfile.TemporaryDirectory() as t:
            root = Path(t) / "atlas"
            (root / "importer/SchemaProbe").mkdir(parents=True)
            (root / "importer/SchemaProbe/SchemaProbe.csproj").write_text(
                "<Project/>"
            )
            packaged = root / "schema-probe/SchemaProbe.dll"
            packaged.parent.mkdir(parents=True)
            packaged.write_bytes(b"old helper")
            os.utime(packaged, (1000, 1000))
            source = root / "importer/SchemaProbe/Program.cs"
            source.write_text("// newer source")
            os.utime(source, (2000, 2000))
            os.utime(
                root / "importer/SchemaProbe/SchemaProbe.csproj", (2000, 2000)
            )
            with self.assertRaisesRegex(b.SetupError, "older than its source"):
                b.ensure_schema_probe(root, str(packaged))
            # A current packaged helper (newer than the source) and a
            # packaged layout with no source both stay trusted.
            os.utime(packaged, (3000, 3000))
            # resolve() canonicalises path case on Windows (the temp
            # dir may come back as RUNNER-1 for runneradmin), so
            # compare file identity, not path spelling.
            self.assertTrue(
                os.path.samefile(
                    b.ensure_schema_probe(root, str(packaged)),
                    packaged,
                )
            )

    def test_missing_schema_probe_errors_without_compiling(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t) / "atlas"
            (root / "importer/SchemaProbe").mkdir(parents=True)
            (root / "importer/SchemaProbe/SchemaProbe.csproj").write_text("<Project/>")
            with self.assertRaisesRegex(b.SetupError, "republish_helpers"):
                b.ensure_schema_probe(root)

    def test_packaged_missing_terrain_probe_errors(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t) / "atlas-distribution"
            root.mkdir()
            with self.assertRaisesRegex(b.SetupError, "Reinstall Atlas"):
                b.ensure_terrain_probe(root, Path(t)/"cache", True, b.Reporter())

    def test_shared_helper_sets_and_platforms(self):
        self.assertEqual(len(b.TERRAIN_PROBE_FILES), 6)
        self.assertIn("below-zero/TerrainProbe.dll", b.TERRAIN_PROBE_FILES)
        self.assertTrue(set(b.SCHEMA_PROBE_REQUIRED) <= set(b.SCHEMA_PROBE_FILES))
        self.assertEqual(
            set(b.SUPPORTED_PLATFORMS),
            set(b.CATALOG["python"]["runtimes"])
            & set(b.CATALOG["dotnet"]["runtimes"]),
        )


class BootstrapFallbackTests(unittest.TestCase):
    def test_broken_path_compiler_is_skipped(self):
        compiler, _ = b.find_cpp_compiler(
            system="Linux",
            env={},
            which=lambda name: {"g++": "/broken/g++", "c++": "/usr/bin/c++"}.get(name),
            probe=lambda compiler: compiler == "/usr/bin/c++",
        )
        self.assertEqual(compiler, "/usr/bin/c++")

    def test_version_sort_is_numeric(self):
        names = [Path("14.9"), Path("14.40.33807"), Path("14.39")]
        self.assertEqual(
            [p.name for p in sorted(names, key=b.version_key, reverse=True)],
            ["14.40.33807", "14.39", "14.9"],
        )

    def test_stale_setup_lock_is_broken_fresh_lock_blocks(self):
        with tempfile.TemporaryDirectory() as t:
            cache = Path(t)
            lock = cache / ".setup-lock"
            lock.mkdir()
            owner = lock / "owner.json"
            owner.write_text("{}")
            os.utime(owner, (1000, 1000))
            acquired, stop = b._acquire_setup_lock(
                cache, b.Reporter(), timeout=5, stale_after=60
            )
            stop.set()
            self.assertTrue((acquired / "owner.json").is_file())
            # The fresh lock we now hold blocks a second acquirer.
            with self.assertRaises(b.SetupError):
                b._acquire_setup_lock(
                    cache, b.Reporter(), timeout=0.2, stale_after=3600
                )

    def test_download_discards_complete_part_on_416(self):
        import urllib.error

        payload = b"tool-bytes"
        entry = {
            "url": "https://github.com/example/tool.zip",
            "filename": "tool.zip",
            "sha256": hashlib.sha256(payload).hexdigest(),
        }
        with tempfile.TemporaryDirectory() as t:
            cache = Path(t)
            (cache / "tool.zip.part").write_bytes(payload)
            calls = []

            class Response:
                status = 200
                headers = {"Content-Length": str(len(payload))}

                def __enter__(self):
                    return self

                def __exit__(self, *args):
                    return False

                def __init__(self):
                    self.sent = False

                def read(self, size):
                    if self.sent:
                        return b""
                    self.sent = True
                    return payload

            class Opener:
                def open(self, request, timeout=60):
                    if request.headers.get("Range"):
                        raise urllib.error.HTTPError(
                            request.full_url, 416, "range", None, None
                        )
                    calls.append(request)
                    return Response()

            with mock.patch.object(
                b.urllib.request, "build_opener", return_value=Opener()
            ), mock.patch.object(b.time, "sleep", lambda seconds: None):
                result = b.download(entry, cache, b.Reporter())
            self.assertEqual(result.read_bytes(), payload)
