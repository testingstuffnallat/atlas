import ast
import importlib.util
import re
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
        # Screenshots pin to this version's release tag, not main.
        self.assertIn(
            "https://raw.githubusercontent.com/testingstuffnallat/atlas/v"
            + p.VERSION
            + "/docs/screenshots/Map-Object.png",
            text,
        )
        self.assertNotIn("atlas/main/docs/screenshots/", text)
        # Already-absolute screenshot URLs re-pin, never nest tags.
        self.assertNotIn("/v" + p.VERSION + "/v", text)
        self.assertNotIn("beta.1/v" + p.VERSION, text)
        # Links to files that ship beside the packaged README stay relative.
        self.assertIn("](docs/RELEASING.md)", text)
        self.assertFalse((p.ROOT / "distribution/PUBLIC_README.md").exists())
        # Native package: maintainer docs and the distribution notices
        # copy do not ship, so those links point at the repository and
        # at the THIRD-PARTY copy that does ship.
        native = p.packaged_readme(native=True)
        self.assertIn(
            "](https://github.com/testingstuffnallat/atlas/blob/main/"
            "docs/RELEASING.md)",
            native,
        )
        self.assertIn(
            "](https://github.com/testingstuffnallat/atlas/blob/main/"
            "docs/TARGETED_RULES.md)",
            native,
        )
        self.assertIn("](THIRD-PARTY/THIRD_PARTY_NOTICES.md)", native)
        self.assertNotIn("](distribution/THIRD_PARTY_NOTICES.md)", native)
        for doc in ("docs/MESH_DEPTH.md", "docs/MCP.md"):
            self.assertIn(
                "](https://github.com/testingstuffnallat/atlas/blob/main/"
                + doc
                + ")",
                native,
            )
            self.assertNotIn("](" + doc + ")", native)

    def test_packaged_readme_relative_links_resolve_in_native_package(self):
        # Every relative link/image in the native packaged README
        # must name a file that actually ships beside it: the
        # allowlisted folders plus the files build() writes/copies
        # into the resources root. A new README link to a doc that
        # does not ship fails here instead of in the download.
        shipped = {
            folder + "/" + name
            for folder, names in p.NATIVE_ALLOWLIST.items()
            for name in names
        } | {
            "README.md",
            "LICENSE",
            "VERSION",
            "THIRD-PARTY/THIRD_PARTY_NOTICES.md",
        }
        native = p.packaged_readme(native=True)
        targets = re.findall(r"\]\(([^)\s]+)\)", native) + re.findall(
            r'src="([^"]+)"', native
        )
        relative = [
            target.split("#", 1)[0]
            for target in targets
            if not target.startswith(("http://", "https://", "mailto:", "#"))
        ]
        self.assertTrue(relative)
        self.assertEqual(
            [target for target in relative if target not in shipped], []
        )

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

    def test_native_package_is_exactly_the_allowlist(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            for folder in p.NATIVE_ALLOWLIST:
                p.copy_sources(p.ROOT / folder, out / folder, native=True)
            files = {
                f.relative_to(out).as_posix() for f in out.rglob("*") if f.is_file()
            }
            expected = {
                folder + "/" + name
                for folder, names in p.NATIVE_ALLOWLIST.items()
                for name in names
            }
            self.assertEqual(files, expected)
            for excluded in [
                # Maintainer docs and embedded duplicates.
                "docs/BELOW_ZERO_SUPPORT.md",
                "docs/MAINTAINERS.md",
                "docs/RELEASING.md",
                "docs/TARGETED_RULES.md",
                "docs/MCP.md",
                "docs/command-descriptions.json",
                "docs/command-broken.json",
                "assets/base-plan-floor-plan-test.json",
                "assets/settings-gear.png",
                "assets/terminal.png",
                "assets/find-in-save.png",
                "assets/atlas-icon.rgba",
                "assets/README.md",
                "tools/read_save.py",
                "tools/save_base_plans.py",
                # Helper sources: packaged helpers are prebuilt.
                "tools/raster_mesh_depth.cpp",
                "tools/terrain_mesh_io.h",
                "importer/SchemaProbe/Program.cs",
                "importer/TerrainProbe/Program.cs",
                "importer/README.md",
                # Source-checkout / maintainer tooling.
                "distribution/package_release.py",
                "distribution/republish_helpers.py",
                "distribution/republish_terrain_probe.py",
                "distribution/THIRD_PARTY_NOTICES.md",
            ]:
                self.assertNotIn(excluded, files)
            self.assertFalse(
                any(f.startswith("distribution/licenses/") for f in files)
            )
            p.audit_tree(out)

    def test_every_native_folder_file_is_classified(self):
        # A new file must be decided: ship it (NATIVE_ALLOWLIST) or
        # name it maintainer-only here. Nothing ships by default.
        maintainer_only = {
            "tools": lambda rel: (
                rel.startswith("test_")
                or rel == "test_support.py"
                or rel.endswith((".cpp", ".h"))
                or rel in {"read_save.py", "save_base_plans.py"}
            ),
            "importer": lambda rel: (
                rel == "README.md"
                or rel.startswith(("SchemaProbe/", "TerrainProbe/", "tests/"))
            ),
            "distribution": lambda rel: (
                rel.startswith(("licenses/", "tests/"))
                or rel
                in {
                    "THIRD_PARTY_NOTICES.md",
                    "lock_python_dependencies.py",
                    "package_release.py",
                    "prepare_release_ci.py",
                    "republish_helpers.py",
                    "republish_terrain_probe.py",
                }
            ),
            "assets": lambda rel: rel
            in {
                "Atlas.icns",
                "Atlas.ico",
                "Atlas.rc",
                "README.md",
                "atlas-icon.rgba",
                # Embedded in the binary via include_bytes!.
                "biome-legend.png",
                "marker-colours.png",
                "base-plan-floor-plan-test.json",
                "settings-gear.png",
                "terminal.png",
                "find-in-save.png",
            },
            "docs": lambda rel: rel.startswith("screenshots/")
            or rel
            in {
                ".nojekyll",
                "ARCHITECTURE.md",
                "BELOW_ZERO_SUPPORT.md",
                "GUI_CONSISTENCY.md",
                "MAINTAINERS.md",
                "MCP.md",
                "MESH_DEPTH.md",
                "MESH_DEPTH_PROTOTYPE.md",
                "MODEL_RENDERING.md",
                "RELEASING.md",
                "SECURITY.md",
                "TARGETED_RULES.md",
                "TERRAIN_IMPORT.md",
                "atlas-icon.png",
                "command-descriptions.json",
                "command-broken.json",
                "index.html",
                "TERRAIN_COLOURS.md",
            },
        }
        unclassified = []
        for folder, allowed in p.NATIVE_ALLOWLIST.items():
            for path in sorted((p.ROOT / folder).rglob("*")):
                if not path.is_file():
                    continue
                relative = path.relative_to(p.ROOT / folder)
                if any(part in p.EXCLUDE_PARTS for part in relative.parts):
                    continue
                rel = relative.as_posix()
                if rel not in allowed and not maintainer_only[folder](rel):
                    unclassified.append(folder + "/" + rel)
        self.assertEqual(unclassified, [])

    def test_packaging_gates_on_code_fingerprint_drift(self):
        # The generated closure list and its recorded digests must
        # match the real extractor closure, and the binary must
        # embed the derived fingerprints: packaging either stale
        # side beside the other is refused.
        import_registry = p.check_code_fingerprint_files()
        registry = import_registry.load()
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "atlas"
            binary.write_bytes(b"stale binary")
            with self.assertRaisesRegex(p.SetupError, "Rebuild the binary"):
                p.check_binary_code_fingerprints(binary, import_registry)
            binary.write_bytes(
                b"\0".join(
                    import_registry.compute_code_fingerprint(
                        registry, script["id"]
                    ).encode()
                    for script in registry["scripts"]
                )
            )
            p.check_binary_code_fingerprints(binary, import_registry)

    def test_packaged_python_imports_are_packaged(self):
        # Guardrail: every local module imported by a packaged
        # Python file must itself be packaged. Classification alone
        # missed tools/tech_fragment.py and tools/tech_sizes.py
        # (imported by extract_tech_info.py), which broke Item
        # Properties in the packaged app while source runs worked.
        local = {}
        for folder in p.NATIVE_ALLOWLIST:
            for path in (p.ROOT / folder).rglob("*.py"):
                if any(
                    part in p.EXCLUDE_PARTS
                    for part in path.relative_to(p.ROOT / folder).parts
                ):
                    continue
                rel = path.relative_to(p.ROOT / folder).as_posix()
                local.setdefault(path.stem, []).append((folder, rel))
        missing = []
        for folder, names in p.NATIVE_ALLOWLIST.items():
            for rel in sorted(names):
                if not rel.endswith(".py"):
                    continue
                tree = ast.parse((p.ROOT / folder / rel).read_text(encoding="utf-8"))
                for node in ast.walk(tree):
                    if isinstance(node, ast.Import):
                        modules = [alias.name for alias in node.names]
                    elif (
                        isinstance(node, ast.ImportFrom)
                        and node.module
                        and node.level == 0
                    ):
                        modules = [node.module]
                    else:
                        continue
                    for module in modules:
                        for mod_folder, mod_rel in local.get(
                            module.split(".")[0], []
                        ):
                            if mod_rel not in p.NATIVE_ALLOWLIST[mod_folder]:
                                missing.append(
                                    folder
                                    + "/"
                                    + rel
                                    + " imports "
                                    + module
                                    + " ("
                                    + mod_folder
                                    + "/"
                                    + mod_rel
                                    + " not packaged)"
                                )
        self.assertEqual(sorted(set(missing)), [])

    def test_source_zip_includes_embedded_files_and_tests(self):
        # The source ZIP must build and test standalone: web-map/ is
        # embedded by the Rust binary and was missing, and tools tests
        # were excluded while importer/distribution tests shipped.
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            for folder in p.SOURCE_FOLDERS:
                p.copy_sources(p.ROOT / folder, out / folder, native=False)
            files = {
                f.relative_to(out).as_posix() for f in out.rglob("*") if f.is_file()
            }
            # The source ZIP also writes the adjusted README at its
            # root, beside the copied source folders.
            files.add("README.md")
            for kept in [
                "web-map/index.html",
                "web-map/app.js",
                "web-map/style.css",
                "tools/test_dump_parse.py",
                "importer/tests/test_importer.py",
                "distribution/tests/test_packaging.py",
            ]:
                self.assertIn(kept, files)
            # Every file the binary embeds must be in the source ZIP.
            for rust in (p.ROOT / "src").rglob("*.rs"):
                for target in re.findall(
                    r'include_(?:str|bytes)!\("([^"]+)"\)',
                    rust.read_text(encoding="utf-8"),
                ):
                    embedded = (rust.parent / target).resolve()
                    relative = embedded.relative_to(p.ROOT.resolve()).as_posix()
                    self.assertIn(relative, files, f"{rust} embeds {target}")
            # Screenshots stay in the repository, not the ZIP.
            self.assertFalse(
                any(f.startswith("docs/screenshots/") for f in files)
            )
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

    def test_packaged_terrain_probe_is_stamped_like_schema_probe(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "publish"
            for folder in [source, source / "below-zero"]:
                folder.mkdir(parents=True)
                for name in p.TERRAIN_HELPER_FILES:
                    (folder / name).write_bytes(b"helper")
            target = root / "resources/terrain-probe"
            p.copy_terrain_helper(source, target)
            self.assertTrue((target / ".atlas-helper-source.json").is_file())
            sources = p.helper_source_files(p.ROOT / "importer/TerrainProbe")
            os.utime(target / "TerrainProbe.dll", (1000, 1000))
            self.assertFalse(
                p.helper_stale(
                    [target / "TerrainProbe.dll"], sources, stamp_dir=target
                )
            )

    def test_supplied_terrain_probe_older_than_source_is_rejected(self):
        # An unstamped supplied helper used to skip the stale check
        # entirely (only a stamped one was checked), so packaging
        # could ship and stamp a helper older than the source.
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "publish"
            for folder in [source, source / "below-zero"]:
                folder.mkdir(parents=True)
                for name in p.TERRAIN_HELPER_FILES:
                    path = folder / name
                    path.write_bytes(b"old helper")
                    os.utime(path, (1000, 1000))
            with self.assertRaisesRegex(p.SetupError, "older than"):
                p.prepare_terrain(str(source), None)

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
