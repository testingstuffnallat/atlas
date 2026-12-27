import base64
import importlib.util
import io
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch
from PIL import Image

SPEC = importlib.util.spec_from_file_location(
    "crafting_icons",
    Path(__file__).resolve().parents[2] / "tools/extract_crafting_icons.py",
)
m = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(m)


class Icons(unittest.TestCase):
    def test_catalog_dependency_is_read_from_tables_not_bundle_name_guess(self):
        ids = [
            "Assets/Atlases/Items.spriteatlas",
            "/StandaloneLinux64/arbitrary_hash.bundle",
        ]
        entries = struct.pack("<i14i", 2, 0, 2, 0, 0, -1, 0, 2, 1, 0, -1, 0, 0, 0, 0)
        buckets = struct.pack("<4i", 1, 0, 1, 1)
        catalog = dict(
            m_InternalIds=ids,
            m_EntryDataString=base64.b64encode(entries),
            m_BucketDataString=base64.b64encode(buckets),
        )
        self.assertEqual(m.atlas_dependencies(catalog), ["arbitrary_hash.bundle"])
        catalog["m_EntryDataString"] = base64.b64encode(entries[:-1])
        with self.assertRaises(ValueError):
            m.atlas_dependencies(catalog)

    def test_exact_atlas_and_casefold_matching_and_pixels_preserved(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "assets.xml").write_text("""<Assets>
              <Asset><Name>TiTaNiUm</Name><Container>Assets/Atlases/Items.spriteatlas</Container><Type>Sprite</Type><PathID>9</PathID></Asset>
              <Asset><Name>Fish</Name><Container>Assets/Atlases/Log.spriteatlas</Container><Type>Sprite</Type><PathID>10</PathID></Asset>
            </Assets>""")
            image = Image.new("RGBA", (3, 2), (0, 0, 0, 0))
            image.putpixel((0, 0), (250, 10, 20, 255))
            image.putpixel((2, 1), (10, 220, 30, 255))
            image.save(root / "TiTaNiUm @9.png")
            recipes = [dict(tech_type="Titanium"), dict(tech_type="Fish")]
            index = m.export_atlas_icons(root, root)
            self.assertEqual(m.missing_recipe_icons(recipes, index), ["Fish"])
            result = Image.open(root / index["titanium"])
            self.assertEqual(list(image.getdata()), list(result.getdata()))
            self.assertTrue(all("icon" not in recipe for recipe in recipes))

    def test_ambiguous_sprite_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            node = "<Asset><Name>Fish</Name><Container>A/Items.spriteatlas</Container><Type>Sprite</Type><PathID>1</PathID></Asset>"
            (root / "assets.xml").write_text("<Assets>" + node + node + "</Assets>")
            with self.assertRaises(ValueError):
                m.sprite_index(root)


FAKE_ASSETSTUDIO = '''
import base64, json, sys
from pathlib import Path

args = sys.argv[1:]
with Path(__file__).with_name("calls.jsonl").open("a") as log:
    log.write(json.dumps(args) + "\\n")
destination = Path(args[args.index("-o") + 1])
destination.mkdir(parents=True, exist_ok=True)
sprites = [("Titanium", 9, ["Items"]), ("Fish", 10, ["Log"])]
if "dump" in args:
    for name, path_id, tags in sprites:
        (destination / f"{name} @{path_id}.txt").write_text(
            json.dumps({"m_AtlasTags": tags})
        )
else:
    entries = "".join(
        "<Asset><Name>%s</Name>"
        "<Container>Assets/Atlases/Items.spriteatlas</Container>"
        "<Type>Sprite</Type><PathID>%d</PathID></Asset>" % (name, path_id)
        for name, path_id, _ in sprites
    )
    (destination / "assets.xml").write_text("<Assets>" + entries + "</Assets>")
    png = base64.b64decode(PNG_B64)
    for name, path_id, _ in sprites:
        (destination / f"{name} @{path_id}.png").write_bytes(png)
'''


class CachedExportTests(unittest.TestCase):
    def test_both_passes_cached_and_outputs_identical_on_rerun(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game = root / "game"
            aa = game / "StreamingAssets/aa"
            (aa / "StandaloneOSX").mkdir(parents=True)
            bundle = aa / "StandaloneOSX/atlas.bundle"
            bundle.write_bytes(b"atlas bundle v1")
            ids = [
                "Assets/Atlases/Items.spriteatlas",
                "/StandaloneOSX/atlas.bundle",
            ]
            entries = struct.pack(
                "<i14i", 2, 0, 2, 0, 0, -1, 0, 2, 1, 0, -1, 0, 0, 0, 0
            )
            buckets = struct.pack("<4i", 1, 0, 1, 1)
            (aa / "catalog.json").write_text(
                json.dumps(
                    dict(
                        m_InternalIds=ids,
                        m_EntryDataString=base64.b64encode(entries).decode(),
                        m_BucketDataString=base64.b64encode(buckets).decode(),
                    )
                )
            )
            image = Image.new("RGBA", (2, 2), (250, 10, 20, 255))
            buffer = io.BytesIO()
            image.save(buffer, format="PNG")
            fake = root / "AssetStudioModCLI.dll"
            fake.write_text(
                "PNG_B64 = "
                + repr(base64.b64encode(buffer.getvalue()).decode())
                + "\n"
                + FAKE_ASSETSTUDIO
            )
            config = root / "tools.json"
            config.write_text(
                json.dumps(
                    dict(dotnet=sys.executable, assetstudio=str(fake))
                )
            )
            recipes = root / "recipes.json"
            output = root / "data"
            output.mkdir()
            work = root / "work/crafting-icons"
            argv = [
                "extract_crafting_icons.py",
                "--game",
                str(game),
                "--tool-config",
                str(config),
                "--recipes",
                str(recipes),
                "--output",
                str(output),
                "--work",
                str(work),
            ]

            def run():
                recipes.write_text(
                    json.dumps(
                        [dict(tech_type="Titanium"), dict(tech_type="Fish")]
                    )
                )
                with patch.object(sys, "argv", argv):
                    m.main()
                calls = [
                    json.loads(line)
                    for line in (root / "calls.jsonl")
                    .read_text()
                    .splitlines()
                ]
                index = json.loads(
                    (output / "crafting-icons.json").read_text()
                )
                attached = json.loads(recipes.read_text())
                icons = {
                    path.name: path.read_bytes()
                    for path in (output / "crafting-icons").glob("*.png")
                }
                return calls, index, attached, icons

            calls, index, attached, icons = run()
            # One sprite export and one sprite dump, both over the staged
            # bundles, with the original options.
            self.assertEqual(len(calls), 2)
            self.assertNotIn("dump", calls[0])
            self.assertIn("--export-asset-list", calls[0])
            self.assertEqual(calls[1][calls[1].index("-m") + 1], "dump")
            for call in calls:
                self.assertEqual(call[call.index("-t") + 1], "sprite")
                self.assertTrue(call[0].endswith("bundles"))
            # Fish carries the Items container in the asset list but is not
            # tagged Items, so the dump pass still decides membership.
            self.assertEqual(set(index), {"titanium", "Titanium"})
            self.assertTrue(all("icon" not in row for row in attached))

            # A rerun of the same game version reuses both cached exports
            # and produces byte-identical outputs.
            calls2, index2, attached2, icons2 = run()
            self.assertEqual(len(calls2), 2)
            self.assertEqual((index, attached, icons), (index2, attached2, icons2))
            self.assertTrue((root / "work/asset-export-cache").is_dir())

            # A changed bundle invalidates the shared fingerprint.
            bundle.write_bytes(b"atlas bundle v2, longer")
            calls3, index3, _, _ = run()
            self.assertEqual(len(calls3), 4)
            self.assertEqual(index3, index)


class UiIconTests(unittest.TestCase):
    def test_ui_icons_resolve_generic_sprites_and_trim_padding(self):
        from PIL import Image
        with tempfile.TemporaryDirectory() as tmp:
            root, output = Path(tmp) / "sprites", Path(tmp) / "out"
            root.mkdir(); output.mkdir()
            rows = ""
            for i, name in enumerate(["PDA", "DataBox", "Scanner", "Hand", "ScrollHandle", "SignBlueprint", "unknown", "Fragment", "PDA2Broken"]):
                image = Image.new("RGBA", (20, 20), (0, 0, 0, 0))
                for x in range(5, 15):
                    for y in range(5, 15):
                        image.putpixel((x, y), (255, 255, 255, 255))
                image.save(root / f"{name} @{i}.png")
                rows += f"<Asset><Name>{name}</Name><Container>Assets/UI.spriteatlas</Container><Type>Sprite</Type><PathID>{i}</PathID></Asset>"
            (root / "assets.xml").write_text(f"<Assets>{rows}</Assets>")
            result, chosen = m.export_ui_icons(root, output)
            self.assertEqual(chosen["default"], "PDA")
            self.assertEqual(chosen["data-box"], "DataBox")
            self.assertEqual(chosen["object-scan"], "Scanner")
            self.assertEqual(chosen["hand"], "Hand")
            self.assertEqual(chosen["fragment-scan"], "Fragment")
            with Image.open(output / result["__ui__/default"]) as image:
                self.assertEqual(image.size, (10, 10))


if __name__ == "__main__":
    unittest.main()
