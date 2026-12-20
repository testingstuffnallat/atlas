import importlib.util
from pathlib import Path
import sys
import tempfile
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
            resolved = p.prepare_terrain(str(source), None)
            # A Subnautica-only helper must not package: Below Zero terrain
            # needs its own variant beside it.
            with self.assertRaisesRegex(p.SetupError, "Below Zero TerrainProbe"):
                p.copy_terrain_helper(resolved, root / "package")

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


if __name__ == "__main__":
    unittest.main()
