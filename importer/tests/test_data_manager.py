import importlib.util, json, sys, tempfile, unittest, hashlib
from pathlib import Path

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))
import data_sections as sections
import manage_data


class DataManagerTests(unittest.TestCase):
    def fixture(self, root):
        root.mkdir()
        (root / "crafting-icons").mkdir()
        (root / "crafting-icons/icon.png").write_bytes(b"icon")
        (root / "event-audio").mkdir()
        (root / "event-audio/a.wav").write_bytes(b"audio")
        (root / "encyclopedia-images").mkdir()
        (root / "encyclopedia-images/a.png").write_bytes(b"image")
        for name, doc in [
            (
                "recipes.json",
                [{"tech_type": "Titanium", "icon": "crafting-icons/icon.png"}],
            ),
            (
                "events.json",
                {
                    "media_version": 2,
                    "events": [{"id": "a", "audio": [{"path": "event-audio/a.wav"}]}],
                },
            ),
            (
                "encyclopedia.json",
                {"entries": [{"id": "a", "image": "encyclopedia-images/a.png"}]},
            ),
            ("manifest.json", {"schema_version": 1, "source_assembly_sha256": "same"}),
        ]:
            (root / name).write_text(json.dumps(doc))

    def test_ownership_is_disjoint_and_rejects_unknown_sections(self):
        names = [f for p in sections.CATALOG for f in p["files"]]
        self.assertEqual(len(names), len(set(names)))
        self.assertIn("depth-surface.bin", sections.files("terrain", "subnautica"))
        with self.assertRaises(ValueError):
            sections.files("../", "subnautica")

    def test_tools_group_selects_ordinary_planning_parts(self):
        # Fragment Models are Unfinished: ordinary Tools excludes
        # them, and "unfinished" selects every unfinished model.
        self.assertEqual(
            [part["key"] for part in sections.selected("tools", "subnautica")],
            ["planning", "field-guide"],
        )
        self.assertEqual(
            [part["key"] for part in sections.selected("unfinished", "subnautica")],
            ["aurora-models", "base-models", "object-models", "fragment-models"],
        )
        self.assertTrue(
            {"aurora-models", "base-models", "object-models"}.isdisjoint(
                part["key"] for part in sections.selected("map", "subnautica")
            )
        )
        self.assertEqual(
            [part["key"] for part in sections.selected("planning", "subnautica")],
            ["planning"],
        )

    def test_delete_each_media_subtype_preserves_entries_and_other_sections(self):
        for key, folder, doc, field in [
            ("icons", "crafting-icons", "recipes.json", "icon"),
            ("audio", "event-audio", "events.json", "audio"),
            (
                "encyclopedia-images",
                "encyclopedia-images",
                "encyclopedia.json",
                "image",
            ),
        ]:
            with self.subTest(key=key), tempfile.TemporaryDirectory() as temp:
                root = Path(temp) / "data"
                self.fixture(root)
                state = Path(temp) / "crafting.json"
                state.write_text("keep")
                manage_data.delete(root, key)
                self.assertFalse((root / folder).exists())
                self.assertTrue((root / doc).is_file())
                self.assertEqual(state.read_text(), "keep")
                data = json.loads((root / doc).read_text())
                row = (
                    data[0]
                    if isinstance(data, list)
                    else data.get("entries", data.get("events"))[0]
                )
                self.assertFalse(row.get(field))
                manifest = json.loads((root / "manifest.json").read_text())
                for name, info in manifest["files"].items():
                    self.assertEqual(
                        hashlib.sha256((root / name).read_bytes()).hexdigest(),
                        info["sha256"],
                    )

    def test_delete_entries_keeps_media_and_all_keeps_personal_state(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / "data"
            self.fixture(root)
            state = Path(temp) / "pins.json"
            state.write_text("keep")
            manage_data.delete(root, "recipes")
            self.assertTrue((root / "crafting-icons/icon.png").is_file())
            self.assertEqual(
                sections.icon_index(root)["Titanium"], "crafting-icons/icon.png"
            )
            manage_data.delete(root, "event-entries")
            self.assertEqual(
                sections.read(root, "event-audio.json")["tracks"]["a"]["audio"][0][
                    "path"
                ],
                "event-audio/a.wav",
            )
            manage_data.delete(root, "all")
            self.assertEqual(list(root.iterdir()), [])
            self.assertEqual(state.read_text(), "keep")

    def test_audio_links_and_extra_events_survive_entry_replacement(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "event-audio").mkdir()
            (root / "event-audio/a.wav").write_bytes(b"a")
            old = {
                "media_version": 2,
                "events": [
                    {"id": "a", "audio": [{"path": "event-audio/a.wav"}]},
                    {"id": "runtime:X", "title": "X", "audio": []},
                ],
            }
            doc = sections.apply_audio(
                {"events": [{"id": "a", "message": "new"}]},
                sections.audio_index(old),
                root,
            )
            self.assertEqual(doc["events"][0]["message"], "new")
            self.assertEqual(len(doc["events"][0]["audio"]), 1)
            self.assertEqual(doc["events"][1]["id"], "runtime:X")

    def test_delete_rolls_back_if_activation_fails(self):
        from unittest.mock import patch

        with tempfile.TemporaryDirectory() as temp:
            root = (Path(temp) / "data").resolve()
            self.fixture(root)
            before = (root / "recipes.json").read_bytes()
            replace = Path.replace

            def fail(source, target):
                if (
                    ".delete-" in source.name
                    and ".delete-backup-" not in source.name
                    and target == root
                ):
                    raise OSError("simulated activation failure")
                return replace(source, target)

            with patch.object(Path, "replace", fail), self.assertRaises(OSError):
                manage_data.delete(root, "recipes")
            self.assertEqual((root / "recipes.json").read_bytes(), before)

    def test_below_zero_mesh_section_is_available_for_terrain_textures(self):
        # Terrain textures sample mesh3d/terrain.bin in both games, so the
        # internal mesh section must not be Subnautica-only: excluding it
        # dropped mesh3d from Below Zero map cache entries and publishing.
        self.assertEqual(
            [p["key"] for p in sections.selected("mesh3d", "below-zero")],
            ["mesh3d"],
        )
        self.assertIn(
            "mesh3d",
            [p["key"] for p in sections.selected("map", "below-zero")],
        )

    def test_fresh_below_zero_map_supplies_internal_mesh_before_texture_check(self):
        import argparse
        import import_game
        from unittest.mock import Mock

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            obj = object.__new__(import_game.Importer)
            obj.identity = "below-zero"
            obj.output = root / "data"
            obj.build = root / "build"
            (obj.build / "data").mkdir(parents=True)
            obj.game = root / "game"
            (obj.game / "Managed").mkdir(parents=True)
            (obj.game / "Managed/Assembly-CSharp.dll").write_bytes(b"assembly")
            obj.args = argparse.Namespace(keep_work=True)
            # Stop at the first extraction: prerequisites must allow a fresh map,
            # without pretending a standalone textures import can create its mesh.
            obj.schema = Mock(side_effect=RuntimeError("extraction reached"))
            with self.assertRaisesRegex(import_game.PartialImport, "extraction reached"):
                obj.execute_addon("map")
            obj.schema.assert_called_once()
            with self.assertRaisesRegex(ValueError, "missing metadata.json"):
                obj.execute_addon("terrain")
            obj.output.mkdir()
            (obj.output / "metadata.json").write_text("{}")
            (obj.output / "manifest.json").write_text('{"source_assembly_sha256": "e020bdf568793dee747a220086c5e53c8b3af5abd959383a31297f303577efe6"}')
            with self.assertRaisesRegex(ValueError, "missing mesh3d/terrain.bin"):
                obj.execute_addon("terrain-colours")

    def test_individual_overlay_import_does_not_rebuild_world_or_require_a_map(self):
        import argparse

        spec = importlib.util.spec_from_file_location(
            "manager_importer", BASE / "import_game.py"
        )
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            obj = object.__new__(module.Importer)
            obj.identity = "subnautica"
            obj.output = root / "data"
            obj.build = root / "build"
            (obj.build / "data").mkdir(parents=True)
            obj.game = root / "game"
            (obj.game / "Managed").mkdir(parents=True)
            (obj.game / "Managed/Assembly-CSharp.dll").write_bytes(b"assembly")
            obj.args = argparse.Namespace(keep_work=True, cancel_file=None)
            obj.schema = lambda: None
            obj.spawn_area = lambda: (
                obj.build / "data/lifepod-start-mask.bin"
            ).write_bytes(b"mask")
            obj.world_data = lambda: self.fail("Unrelated world rebuild")
            world = obj.game / "StreamingAssets/SNUnmanagedData/Build18"
            world.mkdir(parents=True, exist_ok=True)
            (world / "biomeMap.bin").touch()
            obj.execute_addon("lifepod")
            self.assertEqual(
                (obj.output / "lifepod-start-mask.bin").read_bytes(), b"mask"
            )
            self.assertFalse((obj.output / "metadata.json").exists())


if __name__ == "__main__":
    unittest.main()


class ReferenceMediaTests(unittest.TestCase):
    def test_staging_links_unchanged_files_but_manifest_and_replacements_are_isolated(
        self,
    ):
        import hashlib

        with tempfile.TemporaryDirectory() as t:
            source = Path(t) / "data"
            source.mkdir()
            (source / "large.bin").write_bytes(b"original")
            (source / "manifest.json").write_text("{}")
            ready = Path(t) / "ready"
            sections.clone_unchanged(source, ready)
            (ready / "manifest.json").write_text('{"new":true}')
            self.assertEqual((source / "manifest.json").read_text(), "{}")
            previous = {
                "large.bin": {
                    "bytes": 8,
                    "sha256": hashlib.sha256(b"original").hexdigest(),
                }
            }
            profile = ready / "map-imports/full-quarter"
            profile.mkdir(parents=True)
            (profile / "tile.bin.z").write_bytes(b"independent")
            self.assertEqual(sections.staged_hashes(ready, source, previous), previous)
            self.assertTrue((profile / "tile.bin.z").is_file())
            (ready / "large.bin").unlink()
            (ready / "large.bin").write_bytes(b"replaced")
            self.assertEqual((source / "large.bin").read_bytes(), b"original")
            self.assertNotEqual(
                sections.staged_hashes(ready, source, previous)["large.bin"]["sha256"],
                previous["large.bin"]["sha256"],
            )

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
                "work/section-cache/recipes/fingerprint.json",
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
                (build / "work/section-cache/recipes/fingerprint.json").is_file()
            )

    def test_delete_all_data_keeps_retained_import_caches(self):
        # The export cache lives in the sibling .import-work scratch,
        # outside the data root manage_data deletes from; deleting all
        # imported data must not take the retained caches with it, so a
        # reimport after deletion still hits them.
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / "data"
            root.mkdir()
            (root / "manifest.json").write_text('{"schema_version": 1}')
            (root / "recipes.json").write_text("[]")
            cache = (
                Path(temp)
                / "data.import-work/build/work/asset-export-cache/abc/1.txt"
            )
            cache.parent.mkdir(parents=True)
            cache.write_bytes(b"export")
            section = (
                Path(temp)
                / "data.import-work/build/work/section-cache/recipes/files/out.json"
            )
            section.parent.mkdir(parents=True)
            section.write_bytes(b"section")
            manage_data.delete(root, "all")
            self.assertEqual(list(root.iterdir()), [])
            self.assertEqual(cache.read_bytes(), b"export")
            self.assertEqual(section.read_bytes(), b"section")


class MeasuredPublicationTests(unittest.TestCase):
    def test_copy_and_hash_report_actual_bytes_without_modifying_source(self):
        import hashlib

        with tempfile.TemporaryDirectory() as t:
            source = Path(t) / "source"
            source.mkdir()
            payload = b"abcd" * 600000
            (source / "large.bin").write_bytes(payload)
            ready = Path(t) / "ready"
            copied = []
            hashed = []
            sections.copy_progress(
                source, ready, lambda fraction, name: copied.append(fraction)
            )
            result = sections.staged_hashes(
                ready, source, {}, lambda fraction, name: hashed.append(fraction)
            )
            self.assertEqual((source / "large.bin").read_bytes(), payload)
            self.assertEqual((ready / "large.bin").read_bytes(), payload)
            self.assertEqual(
                result["large.bin"]["sha256"], hashlib.sha256(payload).hexdigest()
            )
            self.assertEqual(copied[-1], 1.0)
            self.assertEqual(hashed[-1], 1.0)
            self.assertEqual(copied, sorted(copied))
            self.assertEqual(hashed, sorted(hashed))


class LinkPublicationTests(unittest.TestCase):
    def test_copy_progress_links_and_staged_hashes_reuses_known(self):
        import hashlib, os

        with tempfile.TemporaryDirectory() as t:
            source = Path(t) / "source"
            (source / "sub").mkdir(parents=True)
            (source / "sub/a.bin").write_bytes(b"alpha")
            (source / "b.bin").write_bytes(b"beta")
            ready = Path(t) / "ready"
            hashes = sections.copy_progress(source, ready, lambda f, n: None)
            # Same filesystem: files are hardlinked, nothing copied/hashed.
            self.assertEqual(hashes, {})
            self.assertEqual(
                os.stat(source / "b.bin").st_ino, os.stat(ready / "b.bin").st_ino
            )
            known = {
                "b.bin": {
                    "bytes": 4,
                    "sha256": hashlib.sha256(b"beta").hexdigest(),
                }
            }
            result = sections.staged_hashes(ready, Path(t) / "none", {}, known=known)
            self.assertEqual(result["b.bin"], known["b.bin"])
            self.assertEqual(
                result["sub/a.bin"]["sha256"], hashlib.sha256(b"alpha").hexdigest()
            )
            self.assertEqual(list(result), sorted(result))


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

    def test_copy_progress_onto_hardlinked_target_preserves_content(self):
        import os

        with tempfile.TemporaryDirectory() as t:
            source = Path(t) / "build/data"
            source.mkdir(parents=True)
            (source / "metadata.json").write_text('{"width": 1024}')
            ready = Path(t) / "ready"
            ready.mkdir()
            os.link(source / "metadata.json", ready / "metadata.json")
            hashes = sections.copy_progress(
                source / "metadata.json", ready / "metadata.json", lambda f, n: None
            )
            self.assertEqual(hashes, {})
            self.assertEqual(
                (source / "metadata.json").read_text(), '{"width": 1024}'
            )
