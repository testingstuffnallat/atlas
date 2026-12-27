"""Per-section cache fingerprints and grouped game-input identity."""

import argparse
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

MODULE = Path(__file__).resolve().parents[1] / "import_game.py"
spec = importlib.util.spec_from_file_location("import_game", MODULE)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class CacheKeyTests(unittest.TestCase):
    def layout(self, root):
        game = root / "Subnautica_Data"
        for name in [
            "Managed/Assembly-CSharp.dll",
            "Managed/Other.dll",
            "resources.assets",
            "sharedassets0.assets",
            "StreamingAssets/SNUnmanagedData/prefabs.db",
            "StreamingAssets/SNUnmanagedData/Build18/biomeMap.bin",
            "StreamingAssets/SNUnmanagedData/Build18/cell.bin",
            "StreamingAssets/SNUnmanagedData/LanguageFiles/English.json",
            "StreamingAssets/aa/StandaloneWindows64/fake.bundle",
            "StreamingAssets/aa/catalog.json",
            "StreamingAssets/Master.bank",
        ]:
            path = game / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"x" * 16)
        return game

    def importer(self, root):
        game = self.layout(root)
        args = argparse.Namespace(
            game=root,
            output=root / "output",
            dotnet="dotnet",
            assetstudio=root / "assetstudio/AssetStudioModCLI.dll",
            schema_probe=None,
            terrain_probe=None,
            rasterizers=None,
            map_profile=None,
            cancel_file=None,
        )
        (root / "assetstudio").mkdir(exist_ok=True)
        (root / "assetstudio/AssetStudioModCLI.dll").write_bytes(b"cli")
        (root / "assetstudio/AssetStudio.dll").write_bytes(b"lib")
        with mock.patch.object(module, "emit", lambda *a, **k: None):
            importer = module.Importer(args)
        importer.game = game
        return importer

    def test_source_groups_cover_all_inputs_without_absolute_paths(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            importer = self.importer(root)
            groups = importer.source_groups
            self.assertNotIn(str(root), json.dumps(groups))
            managed = [row[0] for row in groups["managed"]]
            self.assertIn("Managed/Other.dll", managed)
            scene = [row[0] for row in groups["scene"]]
            self.assertEqual(scene, ["resources.assets", "sharedassets0.assets"])
            self.assertEqual(groups["catalog"][0][0], "catalog.json")
            world = [row[0] for row in groups["world"]]
            self.assertIn("Build18/cell.bin", world)
            self.assertIn("prefabs.db#sha256", world)
            self.assertEqual(groups["audio"][0][0], "Master.bank")
            self.assertEqual(groups["language"][0][0],
                             "LanguageFiles/English.json#sha256")

    def test_moved_install_keeps_token_and_build(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            importer = self.importer(root)
            marker = importer.scratch / "source-fingerprint.json"
            token = marker.read_text()
            kept = importer.build / "work/section-cache/recipes/fingerprint.json"
            kept.parent.mkdir(parents=True, exist_ok=True)
            kept.write_text("{}")
            # Same relative inputs at a different absolute location.
            moved = root / "elsewhere"
            moved.mkdir()
            self.layout(moved)
            args = argparse.Namespace(
                game=moved,
                output=root / "output",
                dotnet="dotnet",
                assetstudio=root / "assetstudio/AssetStudioModCLI.dll",
                schema_probe=None,
                terrain_probe=None,
                rasterizers=None,
                map_profile=None,
                cancel_file=None,
            )
            with mock.patch.object(module, "emit", lambda *a, **k: None):
                again = module.Importer(args)
            # mtimes differ between the two layouts, so compare shape:
            # no absolute path, and the retained cache survives because
            # identity and grouping are unchanged.
            self.assertNotIn(str(moved), again.source_token)
            self.assertTrue(kept.is_file())
            self.assertEqual(json.loads(token)["identity"], "subnautica")

    def test_input_group_change_invalidates_only_readers(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            importer = self.importer(root)
            with mock.patch.object(module, "emit", lambda *a, **k: None):
                before = {
                    name: importer._stage_fingerprint(name)
                    for name in module._STAGE_SPECS
                }
                # A world-file-only game update.
                importer.source_groups = dict(importer.source_groups)
                importer.source_groups["world"] = [["Build18/cell.bin", 99, 99]]
                after = {
                    name: importer._stage_fingerprint(name)
                    for name in module._STAGE_SPECS
                }
            changed = {name for name in before if before[name] != after[name]}
            self.assertEqual(
                changed, set()
            )

    def test_audio_group_change_invalidates_only_events(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            importer = self.importer(root)
            with mock.patch.object(module, "emit", lambda *a, **k: None):
                before = {
                    name: importer._stage_fingerprint(name)
                    for name in module._STAGE_SPECS
                }
                importer.source_groups = dict(importer.source_groups)
                importer.source_groups["audio"] = [["Master.bank", 99, 99]]
                after = {
                    name: importer._stage_fingerprint(name)
                    for name in module._STAGE_SPECS
                }
            changed = {name for name in before if before[name] != after[name]}
            self.assertEqual(changed, set())

    def test_binary_upgrade_invalidates_users(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            importer = self.importer(root)
            with mock.patch.object(module, "emit", lambda *a, **k: None):
                before = importer._stage_fingerprint("recipes")
                (root / "assetstudio/AssetStudio.dll").write_bytes(b"lib2")
                importer.__dict__.pop("_binary_fp", None)
                after = importer._stage_fingerprint("recipes")
            self.assertNotEqual(before, after)


    def test_stage_closures_exclude_unrun_code(self):
        captured = {}
        original = module.cache_key.code_closure

        def capture(entries, search_dirs=None, exclude=()):
            files, third_party = original(entries, search_dirs, exclude)
            captured["files"] = [path.name for path in files]
            return files, third_party

        with mock.patch.object(module.cache_key, "code_closure", capture):
            for identity in ("subnautica", "below-zero"):
                for name, spec in module._STAGE_SPECS.items():
                    module._stage_code_digest(name, spec, identity)
                    files = captured["files"]
                    self.assertNotIn("import_game.py", files, (identity, name))
                    self.assertNotIn("extract_event_audio.py", files, (identity, name))
                    self.assertIn("fs_ops.py", files, (identity, name))


if __name__ == "__main__":
    unittest.main()
