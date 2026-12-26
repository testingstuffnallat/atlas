import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import zipfile
import unittest

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))
spec = importlib.util.spec_from_file_location("packager", BASE / "package_release.py")
p = importlib.util.module_from_spec(spec)
spec.loader.exec_module(p)


class PackagingTests(unittest.TestCase):
    def test_rejects_game_assets_and_generated_data(self):
        for name in [
            "encyclopedia-textures.json",
            "encyclopedia-details.json",
            "encyclopedia-prefab-data.json",
            "encyclopedia-models.json",
            "world-features.json",
            "metadata.json",
            "objects.bin",
            "Assembly-CSharp.dll",
            "UnityEngine.dll",
            "UnityEngine.CoreModule.dll",
            "terrain.assets",
            "terrain.bin",
            "vertex-types.bin",
            "material-sampling.json",
            "batch.atlasmesh",
            "compiled-batch.optoctrees",
            "map.png",
            "encyclopedia.json",
            "recipes.json",
            "events.json",
            "voice.wav",
            "music.ogg",
            "Master Bank.bank",
            "fmodstudio.dll",
            "libfmodstudio.so",
            "FMODUnity.dll",
            "crafting-icons.json",
            "event-audio.json",
            "gameinfo.json",
            "scene-objects.bin",
            "global-objects.bin",
        ]:
            with tempfile.TemporaryDirectory() as tmp:
                (Path(tmp) / name).write_bytes(b"fixture")
                with self.assertRaises(p.SetupError):
                    p.audit_tree(Path(tmp))

    def test_terrain_helper_copies_only_authored_runtime_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "publish"
            source.mkdir()
            for name in p.TERRAIN_HELPER_FILES + (
                "Assembly-CSharp-firstpass.dll",
                "UnityEngine.CoreModule.dll",
                "UnityEngine.dll",
            ):
                (source / name).write_bytes(b"fixture")
            # A Subnautica-only helper must not package: Below Zero terrain
            # needs its own variant beside it. Both entry points refuse it.
            with self.assertRaisesRegex(p.SetupError, "Below Zero TerrainProbe"):
                p.prepare_terrain(str(source), None)
            with self.assertRaisesRegex(p.SetupError, "Below Zero TerrainProbe"):
                p.copy_terrain_helper(source, root / "package")

    def test_below_zero_terrain_variant_excludes_game_dependencies(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "publish"
            for folder in [source, source / "below-zero"]:
                folder.mkdir(parents=True)
                for name in p.TERRAIN_HELPER_FILES + (
                    "Assembly-CSharp-firstpass.dll",
                    "UnityEngine.dll",
                ):
                    (folder / name).write_text("authored fixture", encoding="utf-8")
            p.copy_terrain_helper(source, root / "package")
            self.assertEqual(
                sorted(x.name for x in (root / "package/below-zero").iterdir()),
                sorted(p.TERRAIN_HELPER_FILES),
            )
            p.audit_tree(root / "package")

    def test_terrain_helper_requires_complete_publish(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(p.SetupError):
                p.prepare_terrain(tmp, None)

    def _managed(self, root, name):
        managed = root / name
        managed.mkdir(parents=True)
        for assembly in p.TERRAIN_BUILD_REFERENCES:
            (managed / assembly).write_bytes(b"fixture")
        return managed

    def test_prepare_terrain_builds_both_variants_from_scratch(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            commands = []

            def fake_run(command, check):
                commands.append(command)
                output = Path(command[command.index("-o") + 1])
                output.mkdir(parents=True, exist_ok=True)
                for name in p.TERRAIN_HELPER_FILES + ("TerrainProbe.pdb",):
                    (output / name).write_bytes(b"authored fixture")

            published = p.prepare_terrain(
                None,
                str(self._managed(root, "Subnautica/Managed")),
                str(self._managed(root, "SubnauticaZero/Managed")),
                published_dir=root / "published",
                run=fake_run,
            )
            self.assertEqual(len(commands), 2)
            self.assertFalse(any("GameProfile" in arg for arg in commands[0]))
            self.assertIn("-p:GameProfile=BelowZero", commands[1])
            self.assertTrue(
                commands[1][commands[1].index("-o") + 1].endswith("below-zero")
            )
            # Symbols from either build are stripped, never packaged.
            self.assertEqual(list(published.rglob("*.pdb")), [])
            p.copy_terrain_helper(published, root / "package")
            self.assertEqual(
                sorted(x.name for x in (root / "package/below-zero").iterdir()),
                sorted(p.TERRAIN_HELPER_FILES),
            )

    def test_prepare_terrain_reports_missing_below_zero_before_building(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            commands = []
            with self.assertRaisesRegex(p.SetupError, "--below-zero-managed"):
                p.prepare_terrain(
                    None,
                    str(self._managed(root, "Subnautica/Managed")),
                    None,
                    published_dir=root / "published",
                    run=lambda command, check: commands.append(command),
                )
            self.assertEqual(commands, [])

    def test_packaged_readme_is_root_readme_with_absolute_screenshots(self):
        text = p.packaged_readme()
        self.assertIn(
            "https://github.com/testingstuffnallat/atlas/releases/latest/download/",
            text,
        )
        self.assertNotIn("atlas-downloads", text)
        self.assertNotIn('src="docs/screenshots/', text)
        self.assertIn(
            "https://raw.githubusercontent.com/testingstuffnallat/atlas/main/"
            "docs/screenshots/Map-Object.png",
            text,
        )
        # Links to files that ship beside the packaged README stay relative.
        self.assertIn("](docs/BASE_BUILDING_RULES.md)", text)
        self.assertFalse((p.ROOT / "distribution/PUBLIC_README.md").exists())

    def test_rejects_embedded_game_dataset(self):
        with tempfile.TemporaryDirectory() as tmp:
            executable = Path(tmp) / "app"
            executable.write_bytes(b"prefix" + p.BINARY_SENTINELS[0])
            with self.assertRaises(p.SetupError):
                p.audit_tree(Path(tmp), executable)

    def test_sources_exclude_private_outputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "src"
            src.mkdir()
            for folder in [
                "data",
                "evidence",
                "outputs",
                "work",
                "target",
                "encyclopedia-textures",
                "encyclopedia-models",
                "encyclopedia-images",
                "crafting-icons",
                "event-audio",
                "mesh3d",
                "terrain-colours",
            ]:
                (src / folder).mkdir()
                (src / folder / "private.txt").write_text("private")
            (src / "authored.py").write_text("pass")
            p.copy_sources(src, root / "out")
            self.assertEqual(
                [str(f.relative_to(root / "out")) for f in (root / "out").rglob("*")],
                ["authored.py"],
            )

    def test_audit_is_case_insensitive_and_catalog_derived(self):
        for relative in [
            "Metadata.json",
            "depth-surface.BIN",
            "ASSEMBLY-CSHARP.DLL",
            "UnityEngine.PhysicsModule.dll",
            # Catalog-owned names the old hand list missed:
            "base-planner-models/model.json",
            "crafting-icons/icon.json",
            "CellsCache/batch.bin",
            # Only the bundled Python runtime may carry images:
            "runtime/map.png",
            "resources/runtime/encyclopedia.png",
        ]:
            with tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b"fixture")
                with self.assertRaises(p.SetupError, msg=relative):
                    p.audit_tree(Path(tmp))
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "resources/runtime/python/lib/icon.png"
            path.parent.mkdir(parents=True)
            path.write_bytes(b"fixture")
            p.audit_tree(Path(tmp))

    def test_audit_scans_helpers_and_archive_members_for_sentinels(self):
        sentinel = p.BINARY_SENTINELS[0]
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "SchemaProbe.dll").write_bytes(b"x" + sentinel)
            with self.assertRaises(p.SetupError):
                p.audit_tree(Path(tmp))
        with tempfile.TemporaryDirectory() as tmp:
            with zipfile.ZipFile(Path(tmp) / "source.zip", "w") as archive:
                archive.writestr("crate/data.json", sentinel)
            with self.assertRaises(p.SetupError):
                p.audit_tree(Path(tmp))
        # Authored source may contain the literal (fixtures, audit code).
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "maps.rs").write_bytes(sentinel)
            report = p.audit_tree(Path(tmp))
            self.assertFalse(report["game_data_present"])

    def test_native_package_excludes_maintainer_only_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            for folder in ["tools", "importer", "distribution", "assets", "docs"]:
                p.copy_sources(p.ROOT / folder, out / folder, native=True)
            files = {
                f.relative_to(out).as_posix() for f in out.rglob("*") if f.is_file()
            }
            for excluded in [
                "docs/BELOW_ZERO_SUPPORT.md",
                "docs/MAINTAINERS.md",
                "assets/base-plan-benchmark.json",
                "distribution/package_release.py",
            ]:
                self.assertNotIn(excluded, files)
            self.assertFalse(
                any(f.startswith("distribution/licenses/") for f in files)
            )
            for kept in [
                "distribution/bootstrap_tools.py",
                "distribution/tool-catalog.json",
                "docs/BASE_BUILDING_RULES.md",
                "assets/atlas-icon.png",
            ]:
                self.assertIn(kept, files)
            p.audit_tree(out)
    def test_packaged_schema_probe_is_stamped_against_bundled_source(self):
        # The package bundles importer/SchemaProbe source beside the
        # prebuilt helper. Without a stamp, bootstrap compares mtimes
        # and an extraction that inverts them would reject the shipped
        # helper and demand a .NET SDK rebuild from the end user.
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "publish"
            source.mkdir()
            for name in p.SCHEMA_PROBE_FILES:
                (source / name).write_bytes(b"helper")
            target = Path(tmp) / "resources/schema-probe"
            p.copy_schema_helper(source, target)
            self.assertTrue((target / ".atlas-helper-source.json").is_file())
            sources = p.helper_source_files(p.ROOT / "importer/SchemaProbe")
            # Even with the helper older than every source file, the
            # content stamp keeps it trusted.
            os.utime(target / "SchemaProbe.dll", (1000, 1000))
            self.assertFalse(
                p.helper_stale(
                    [target / "SchemaProbe.dll"], sources, stamp_dir=target
                )
            )

    def test_supplied_schema_probe_older_than_source_is_rejected(self):
        # An unstamped supplied helper used to skip the stale check
        # entirely, so packaging could ship a helper older than the
        # bundled source and stamp it as current.
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "publish"
            source.mkdir()
            dll = source / "SchemaProbe.dll"
            dll.write_bytes(b"old helper")
            os.utime(dll, (1000, 1000))
            with self.assertRaisesRegex(p.SetupError, "older than"):
                p.prepare_schema(str(source), None)


if __name__ == "__main__":
    unittest.main()
