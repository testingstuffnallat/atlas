import contextlib
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import platform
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
    def test_windows_verbatim_paths_normalise(self):
        self.assertEqual(str(b.normalize_windows_path(r"\\?\C:\Users\user\atlas-data")), r"C:\Users\user\atlas-data")
        self.assertEqual(str(b.normalize_windows_path(r"\\?\UNC\server\share\atlas")), r"\\server\share\atlas")
        self.assertEqual(b.normalize_command([r"\\?\C:\atlas\dotnet.exe", "--info"]), [r"C:\atlas\dotnet.exe", "--info"])

    def test_transient_windows_child_startup_retries(self):
        class Fake:
            def __init__(self, code): self.returncode = code
            def communicate(self, input=None, timeout=None): return ("", "")
        messages = []
        with mock.patch.object(b, "popen_child", side_effect=[Fake(-1073741502), Fake(0)]):
            result = b.run_child(["dotnet", "--info"], logger=messages.append, sleep=lambda _: None)
        self.assertEqual(result.returncode, 0)
        self.assertIn("0xc0000142", messages[0])
        self.assertFalse(b.is_transient_child_failure(returncode=-1073741795))

    def test_dotnet_info_and_pe_architecture(self):
        self.assertEqual(
            b.parse_dotnet_info("Architecture: Arm64\nRID: win-arm64\n"),
            ("arm64", "win-arm64"),
        )
        with tempfile.TemporaryDirectory() as t:
            path = Path(t) / "helper.dll"
            data = bytearray(512)
            data[:2] = b"MZ"
            data[0x3C:0x40] = (128).to_bytes(4, "little")
            data[128:132] = b"PE\0\0"
            data[132:134] = (0x8664).to_bytes(2, "little")
            data[134:136] = (1).to_bytes(2, "little")
            data[148:150] = (240).to_bytes(2, "little")
            data[152:154] = (0x20B).to_bytes(2, "little")
            directories = 152 + 112
            data[directories + 14 * 8 : directories + 14 * 8 + 4] = (4096).to_bytes(4, "little")
            section = 152 + 240
            data[section + 8 : section + 12] = (512).to_bytes(4, "little")
            data[section + 12 : section + 16] = (4096).to_bytes(4, "little")
            data[section + 20 : section + 24] = (256).to_bytes(4, "little")
            data[256 + 16 : 256 + 20] = (1).to_bytes(4, "little")
            path.write_bytes(data)
            self.assertEqual(b._pe_info(path), ("x64", 1))
            b.validate_helper_architecture(path, "arm64", "Helper")

    def _dotnet_args(self, explicit=None, download=False):
        return type("Args", (), {
            "dotnet": explicit,
            "download_tools": download,
            "assetstudio": None,
            "python": sys.executable,
            "python_source": "automatic",
            "rasterizers": None,
            "schema_probe": None,
            "terrain_probe": None,
        })()

    def test_explicit_wrong_architecture_dotnet_hard_fails(self):
        with tempfile.TemporaryDirectory() as t:
            with (
                mock.patch.object(b, "rid", return_value="win-x64"),
                mock.patch.object(b, "command_path", return_value=r"C:\Program Files\dotnet\dotnet.exe"),
                mock.patch.object(b, "dotnet_probe", return_value={"architecture": "arm64", "majors": [8]}),
            ):
                with self.assertRaisesRegex(b.SetupError, "expected x64"):
                    b._prepare_locked(self._dotnet_args("dotnet"), b.Reporter(), Path(t))

    def test_automatic_dotnet_skips_wrong_architecture(self):
        with tempfile.TemporaryDirectory() as t:
            probes = {
                "arm": {"architecture": "arm64", "majors": [8]},
                "x64": {"architecture": "x64", "majors": [8]},
            }
            with (
                mock.patch.object(b, "rid", return_value="win-x64"),
                mock.patch.object(b, "dotnet_candidates", return_value=["arm", "x64"]),
                mock.patch.object(b, "dotnet_probe", side_effect=lambda path, *_: probes[path]),
            ):
                with self.assertRaisesRegex(b.SetupError, "AssetStudioModCLI"):
                    b._prepare_locked(self._dotnet_args(), b.Reporter(), Path(t))

    def test_automatic_dotnet_downloads_pinned_rid_cache(self):
        with tempfile.TemporaryDirectory() as t:
            cache = Path(t)
            installed = []
            def install(entry, cache_arg, destination, reporter, name):
                installed.append(destination)
                destination.mkdir(parents=True)
                path = destination / name
                path.write_text("dotnet")
                return path
            probes = iter([
                {"architecture": "arm64", "majors": [8]},
                {"architecture": "x64", "majors": [8]},
            ])
            with (
                mock.patch.object(b, "rid", return_value="win-x64"),
                mock.patch.object(b, "dotnet_candidates", return_value=["arm"]),
                mock.patch.object(b, "dotnet_probe", side_effect=lambda *_: next(probes)),
                mock.patch.object(b, "install_archive", side_effect=install),
            ):
                with self.assertRaisesRegex(b.SetupError, "AssetStudioModCLI"):
                    b._prepare_locked(self._dotnet_args(download=True), b.Reporter(), cache)
            self.assertEqual(installed[0].name, "dotnet-" + b.CATALOG["dotnet"]["version"] + "-win-x64")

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
            collide_out = root / "collide-out"
            collide_out.mkdir()
            if b._filesystem_case_insensitive(collide_out):
                with self.assertRaises(b.SetupError):
                    b.unpack(archive, collide_out, b.Reporter())
            else:
                # Case variants coexist on this filesystem (the pinned
                # Linux Python archive relies on that for terminfo).
                b.unpack(archive, collide_out, b.Reporter())
                self.assertEqual((collide_out / "Tool.dll").read_text(), "one")
                self.assertEqual((collide_out / "tool.dll").read_text(), "two")
            duplicate = root / "duplicate.zip"
            with zipfile.ZipFile(duplicate, "w") as z:
                z.writestr("same.dll", "one")
                z.writestr("same.dll", "two")
            with self.assertRaises(b.SetupError):
                b.unpack(duplicate, root / "duplicate-out", b.Reporter())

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
                mock.patch.object(b, "python_ready", side_effect=lambda python: "python-env.installing" in str(python)),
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

    def test_emulated_python_still_prefers_native_host_msvc(self):
        with tempfile.TemporaryDirectory() as t:
            program_files = Path(t) / "Program Files"
            install = program_files / "Microsoft Visual Studio/2022/BuildTools"
            for host in ("Hostarm64", "Hostx64"):
                cl = (
                    install
                    / f"VC/Tools/MSVC/14.40.33807/bin/{host}/x64/cl.exe"
                )
                cl.parent.mkdir(parents=True)
                cl.write_bytes(b"MZ")
            (install / "VC/Tools/MSVC/14.40.33807/include").mkdir(parents=True)
            (install / "VC/Tools/MSVC/14.40.33807/lib/x64").mkdir(parents=True)
            kits = Path(t) / "Program Files (x86)/Windows Kits/10"
            (kits / "Include/10.0.22621.0/ucrt").mkdir(parents=True)
            (kits / "Include/10.0.22621.0/um").mkdir(parents=True)
            (kits / "Lib/10.0.22621.0/ucrt/x64").mkdir(parents=True)
            (kits / "Lib/10.0.22621.0/um/x64").mkdir(parents=True)
            with (
                mock.patch.object(b.platform, "machine", return_value="ARM64"),
                mock.patch.object(
                    b.sysconfig, "get_platform", return_value="win-amd64"
                ),
            ):
                compiler, _overlay = b.find_cpp_compiler(
                    system="Windows",
                    env={
                        "ProgramFiles": str(program_files),
                        "ProgramFiles(x86)": str(Path(t) / "Program Files (x86)"),
                    },
                    which=lambda name: None,
                    runner=lambda *a, **k: (_ for _ in ()).throw(OSError("no cmd")),
                )
            self.assertIn("Hostarm64", compiler)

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
            self.assertIn("atlas-build-tools-v4", seen["url"])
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
            self.assertIn("Reusing Cached Download tool.zip", output.getvalue())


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


class PythonBootstrapTests(unittest.TestCase):
    def base_info(self, executable=None):
        return {
            "executable": executable or sys.executable,
            "sys_executable": executable or sys.executable,
            "version": ".".join(str(part) for part in sys.version_info[:3]),
            "version_info": tuple(sys.version_info[:3]),
            "architecture": b._normalize_architecture(platform.machine()) or "x64",
            "machine": platform.machine(),
            "bits": 64,
            "implementation": "CPython",
            "source": "automatic",
        }

    def venv_executable(self, cache):
        return Path(cache) / "python-env" / (
            "Scripts/python.exe" if os.name == "nt" else "bin/python"
        )

    def write_venv(self, cache, stamp):
        executable = self.venv_executable(cache)
        executable.parent.mkdir(parents=True, exist_ok=True)
        executable.write_bytes(b"python")
        if stamp is not None:
            b._write_python_env_stamp(Path(cache) / "python-env", stamp)
        return executable

    def matching_stamp(self, source="system"):
        return b._python_env_stamp(
            self.base_info(), source, b._requirements_lock_sha256()
        )

    def test_stamped_venv_is_reused_offline_without_installing(self):
        with tempfile.TemporaryDirectory() as t:
            cache = Path(t)
            executable = self.write_venv(cache, self.matching_stamp())
            with (
                mock.patch.object(
                    b, "check_python_base", return_value=self.base_info()
                ),
                # The stamped venv is package-ready; the selected base is not.
                mock.patch.object(b, "python_ready", side_effect=lambda python: "python-env" in str(python)),
                mock.patch.object(b, "run") as run,
            ):
                selected = b.prepare_python(
                    sys.executable, cache, False, b.Reporter(), source="automatic"
                )
            self.assertEqual(selected, str(executable.absolute()))
            run.assert_not_called()
            stamp = b._read_python_env_stamp(cache / "python-env")
            self.assertEqual(stamp["source"], "automatic")
            self.assertEqual(stamp["base_executable"], os.path.abspath(sys.executable))
            self.assertEqual(
                stamp["requirements_lock_sha256"], b._requirements_lock_sha256()
            )
            self.assertEqual(stamp["packages"], b._expected_python_packages())

    def test_stamp_mismatch_is_not_reused_offline(self):
        with tempfile.TemporaryDirectory() as t:
            cache = Path(t)
            stamp = self.matching_stamp()
            stamp["requirements_lock_sha256"] = "0" * 64
            self.write_venv(cache, stamp)
            with (
                mock.patch.object(
                    b, "check_python_base", return_value=self.base_info()
                ),
                mock.patch.object(b, "python_ready", side_effect=[False, False]),
                mock.patch.object(b, "run") as run,
            ):
                with self.assertRaisesRegex(b.SetupError, "Enable downloads"):
                    b.prepare_python(sys.executable, cache, False, b.Reporter())
            run.assert_not_called()

    def test_stamp_mismatch_rebuilds_in_staging_and_restamps(self):
        with tempfile.TemporaryDirectory() as t:
            cache = Path(t)
            stamp = self.matching_stamp()
            stamp["base_executable"] = str(cache / "other-python")
            self.write_venv(cache, stamp)
            calls = []

            def fake_run(command, *args, **kwargs):
                calls.append(command)
                (cache / "python-env.installing").mkdir(exist_ok=True)
                return ""

            with (
                mock.patch.object(
                    b, "check_python_base", return_value=self.base_info()
                ),
                mock.patch.object(
                    b, "python_ready",
                    side_effect=lambda python: "python-env.installing" in str(python),
                ),
                mock.patch.object(b, "run", side_effect=fake_run),
            ):
                selected = b.prepare_python(
                    sys.executable, cache, True, b.Reporter(), source="system"
                )
            self.assertEqual(selected, str(self.venv_executable(cache).absolute()))
            self.assertFalse((cache / "python-env.installing").exists())
            stamp = b._read_python_env_stamp(cache / "python-env")
            self.assertEqual(stamp["source"], "system")
            self.assertEqual(stamp["base_version"], self.base_info()["version"])
            self.assertEqual(
                stamp["architecture"], self.base_info()["architecture"]
            )
            self.assertEqual(
                stamp["requirements_lock_sha256"], b._requirements_lock_sha256()
            )
            self.assertEqual(stamp["packages"], b._expected_python_packages())
            pip_install = calls[-1]
            for option in (
                "--require-hashes",
                "--isolated",
                "--only-binary=:all:",
                "--no-deps",
            ):
                self.assertIn(option, pip_install)
            self.assertTrue(pip_install[-1].endswith("python-requirements.lock"))

    def test_ready_selected_python_works_offline(self):
        with tempfile.TemporaryDirectory() as t:
            with (
                mock.patch.object(
                    b, "check_python_base", return_value=self.base_info()
                ),
                mock.patch.object(b, "python_ready", return_value=True),
                mock.patch.object(b, "run") as run,
            ):
                selected = b.prepare_python(
                    sys.executable, Path(t), False, b.Reporter(), source="system"
                )
            self.assertEqual(selected, sys.executable)
            run.assert_not_called()

    def test_offline_not_ready_error_is_short_without_manual_instruction(self):
        with tempfile.TemporaryDirectory() as t:
            with (
                mock.patch.object(
                    b, "check_python_base", return_value=self.base_info()
                ),
                mock.patch.object(b, "python_ready", side_effect=[False, False]),
                mock.patch.object(b, "run") as run,
            ):
                with self.assertRaises(b.SetupError) as caught:
                    b.prepare_python(sys.executable, Path(t), False, b.Reporter())
            run.assert_not_called()
            message = str(caught.exception)
            self.assertIn("Enable downloads or reconnect", message)
            for forbidden in ("python.org", "Install", "provide", "select a"):
                self.assertNotIn(forbidden, message)

    def test_store_alias_is_structured_unusable_without_manual_instruction(self):
        with mock.patch.object(b, "run_child") as run:
            with self.assertRaises(b.PythonBaseUnusable) as caught:
                b.check_python_base(
                    r"C:\Users\x\AppData\Local\Microsoft\WindowsApps\python.exe"
                )
        run.assert_not_called()
        self.assertEqual(caught.exception.code, "python_base_unusable")
        for forbidden in ("python.org", "Install", "set a real"):
            self.assertNotIn(forbidden, str(caught.exception))
        # A private base failure is a real error, not a retry code.
        with self.assertRaises(b.SetupError) as private:
            b.check_python_base(
                r"C:\Users\x\AppData\Local\Microsoft\WindowsApps\python.exe",
                source="private",
            )
        self.assertNotIsInstance(private.exception, b.PythonBaseUnusable)

    def test_emulated_x64_python_on_windows_arm64_is_x64(self):
        # Windows ARM64 emulation: platform.machine() reports the
        # native ARM64 host, sysconfig.get_platform() the x64
        # interpreter. Architecture, RID and venv stamp must follow
        # the interpreter; compiler host folders stay native.
        info = {
            "implementation": "CPython",
            "version": [3, 13, 7],
            "bits": 64,
            "machine": "ARM64",
            "platform": "win-amd64",
            "executable": sys.executable,
        }
        result = subprocess.CompletedProcess([], 0, stdout=json.dumps(info), stderr="")
        with mock.patch.object(b, "run_child", return_value=result):
            base = b.check_python_base(sys.executable, source="system")
        self.assertEqual(base["architecture"], "x64")
        self.assertEqual(base["machine"], "ARM64")
        self.assertEqual(base["platform"], "win-amd64")
        stamp = b._python_env_stamp(base, "system", "0" * 64)
        self.assertEqual(stamp["architecture"], "x64")
        with (
            mock.patch.object(b.platform, "system", return_value="Windows"),
            mock.patch.object(b.platform, "machine", return_value="ARM64"),
            mock.patch.object(b.sysconfig, "get_platform", return_value="win-amd64"),
        ):
            self.assertEqual(b.rid(), "win-x64")
            self.assertEqual(b._interpreter_architecture(), "x64")
            self.assertEqual(b._host_architecture(), "arm64")
        # A native ARM64 interpreter remains unsupported, not
        # silently treated as x64.
        with (
            mock.patch.object(b.platform, "system", return_value="Windows"),
            mock.patch.object(b.platform, "machine", return_value="ARM64"),
            mock.patch.object(b.sysconfig, "get_platform", return_value="win-arm64"),
        ):
            with self.assertRaisesRegex(b.SetupError, "Windows ARM64 is not supported"):
                b.rid()
        self.assertEqual(b._normalize_architecture("AMD64", "win-arm64"), "arm64")
        self.assertEqual(
            b._normalize_architecture("arm64", "macosx-10.9-universal2"), "arm64"
        )
        self.assertIsNone(b._normalize_architecture("i386", "win32"))

    def test_incomplete_or_unsupported_base_is_structured_unusable(self):
        incomplete = subprocess.CompletedProcess(
            [], 1, stdout="", stderr="ModuleNotFoundError: No module named 'ensurepip'"
        )
        with mock.patch.object(b, "run_child", return_value=incomplete):
            with self.assertRaises(b.PythonBaseUnusable) as caught:
                b.check_python_base(sys.executable, source="system")
        self.assertIn("ensurepip", str(caught.exception))
        self.assertNotIn("python.org", str(caught.exception))
        for info in (
            {"implementation": "PyPy", "version": [3, 11, 0], "bits": 64,
             "machine": "x86_64", "executable": sys.executable},
            {"implementation": "CPython", "version": [3, 14, 0], "bits": 64,
             "machine": "x86_64", "executable": sys.executable},
            {"implementation": "CPython", "version": [3, 12, 0], "bits": 32,
             "machine": "x86_64", "executable": sys.executable},
            {"implementation": "CPython", "version": [3, 12, 0], "bits": 64,
             "machine": "i386", "executable": sys.executable},
        ):
            result = subprocess.CompletedProcess(
                [], 0, stdout=json.dumps(info), stderr=""
            )
            with mock.patch.object(b, "run_child", return_value=result):
                with self.assertRaises(b.PythonBaseUnusable, msg=str(info)):
                    b.check_python_base(sys.executable)

    def test_prepare_python_source_controls_retry_code(self):
        def incomplete(python, source="automatic"):
            raise b._python_base_error("incomplete base", source, python)

        with tempfile.TemporaryDirectory() as t:
            with mock.patch.object(b, "check_python_base", side_effect=incomplete):
                with self.assertRaises(b.PythonBaseUnusable):
                    b.prepare_python(
                        sys.executable, Path(t), True, b.Reporter(), source="system"
                    )
                with self.assertRaises(b.SetupError) as private:
                    b.prepare_python(
                        sys.executable, Path(t), True, b.Reporter(), source="private"
                    )
            self.assertNotIsInstance(private.exception, b.PythonBaseUnusable)
            with self.assertRaisesRegex(b.SetupError, "Unknown Python source"):
                b.prepare_python(
                    sys.executable, Path(t), True, b.Reporter(), source="manual"
                )

    def test_venv_failure_due_to_base_is_unusable_and_keeps_old_env(self):
        with tempfile.TemporaryDirectory() as t:
            cache = Path(t)
            executable = self.write_venv(cache, None)
            (cache / "python-env/old.txt").write_text("old")

            def fake_run(command, *args, **kwargs):
                (cache / "python-env.installing").mkdir(exist_ok=True)
                raise b.SetupError("Tool step failed\nensurepip is not available")

            with (
                mock.patch.object(
                    b, "check_python_base", return_value=self.base_info()
                ),
                mock.patch.object(b, "python_ready", side_effect=[False, False]),
                mock.patch.object(b, "run", side_effect=fake_run),
            ):
                with self.assertRaises(b.PythonBaseUnusable):
                    b.prepare_python(sys.executable, cache, True, b.Reporter())
            self.assertTrue(executable.is_file())
            self.assertEqual((cache / "python-env/old.txt").read_text(), "old")
            self.assertFalse((cache / "python-env.installing").exists())

    def test_pip_network_failure_is_reconnect_not_base_unusable(self):
        with tempfile.TemporaryDirectory() as t:
            cache = Path(t)
            outcomes = [
                "",
                "",
                b.SetupError(
                    "Tool step failed\nTemporary failure in name resolution"
                ),
            ]

            def fake_run(command, *args, **kwargs):
                (cache / "python-env.installing").mkdir(exist_ok=True)
                outcome = outcomes.pop(0)
                if isinstance(outcome, Exception):
                    raise outcome
                return outcome

            with (
                mock.patch.object(
                    b, "check_python_base", return_value=self.base_info()
                ),
                mock.patch.object(b, "python_ready", side_effect=[False, False]),
                mock.patch.object(b, "run", side_effect=fake_run),
            ):
                with self.assertRaises(b.SetupError) as caught:
                    b.prepare_python(sys.executable, cache, True, b.Reporter())
            self.assertNotIsInstance(caught.exception, b.PythonBaseUnusable)
            self.assertIn("Reconnect", str(caught.exception))
            self.assertFalse((cache / "python-env.installing").exists())

    def test_python_source_argument_and_check_only(self):
        args = b.parser().parse_args(
            [
                "--tools-dir", "tools",
                "--python", "/selected/python",
                "--python-source", "private",
            ]
        )
        self.assertEqual(args.python, "/selected/python")
        self.assertEqual(args.python_source, "private")
        self.assertEqual(
            b.parser().parse_args(["--tools-dir", "tools"]).python_source,
            "automatic",
        )
        for source in b.PYTHON_SOURCES:
            parsed = b.parser().parse_args(
                ["--tools-dir", "tools", "--python-source", source]
            )
            self.assertEqual(parsed.python_source, source)
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit):
                b.parser().parse_args(
                    ["--tools-dir", "tools", "--python-source", "manual"]
                )
        seen = {}

        def fake_prepare(args, reporter):
            seen["download_tools"] = args.download_tools
            seen["python_source"] = args.python_source
            return {"config_path": "tools/tool-config.json"}

        output = io.StringIO()
        with (
            mock.patch.object(
                sys,
                "argv",
                [
                    "bootstrap_tools.py",
                    "--tools-dir", "tools",
                    "--json",
                    "--check-only",
                    "--download-tools",
                    "--python", "/selected/python",
                    "--python-source", "bundled",
                ],
            ),
            mock.patch.object(b, "prepare", side_effect=fake_prepare),
            contextlib.redirect_stdout(output),
        ):
            self.assertEqual(b.main(), 0)
        self.assertFalse(seen["download_tools"])
        self.assertEqual(seen["python_source"], "bundled")

    def test_main_retains_structured_unusable_code_and_exit(self):
        output = io.StringIO()
        with (
            mock.patch.object(
                sys, "argv", ["bootstrap_tools.py", "--tools-dir", "tools", "--json"]
            ),
            mock.patch.object(
                b,
                "prepare",
                side_effect=b.PythonBaseUnusable(
                    "incomplete base", source="system", python="/selected/python"
                ),
            ),
            contextlib.redirect_stdout(output),
        ):
            self.assertEqual(b.main(), 1)
        event = json.loads(output.getvalue())
        self.assertEqual(event["event"], "error")
        self.assertEqual(event["code"], "python_base_unusable")
        self.assertEqual(event["message"], "incomplete base")
