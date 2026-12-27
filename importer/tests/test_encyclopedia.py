"""Synthetic PDA extraction checks; no game entries or images are bundled."""

import importlib.util, json, tempfile, unittest
from pathlib import Path

MODULE = Path(__file__).resolve().parents[2] / "tools/extract_encyclopedia.py"
spec = importlib.util.spec_from_file_location("encyclopedia_extract", MODULE)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


def dump(key="Synthetic", image=0, file=0):
    return (
        "List`1 encyclopedia\n\t\tArray Array\n\t\tint size = 1\n\t\t\t[0]\n\t\t\tEntryData data\n"
        + f'\t\t\t\tstring key = "{key}"\n\t\t\t\tstring path = "Branch/Leaf"\n\t\t\t\tSInt32 kind = 0\n\t\t\t\tPPtr<Texture2D> image\n\t\t\t\t\tint m_FileID = {file}\n\t\t\t\t\tSInt64 m_PathID = {image}\n'
    )


class EncyclopediaTests(unittest.TestCase):
    def test_array_and_pointer(self):
        entry = module.entries_from_dump(dump(image=77))[0]
        self.assertEqual(entry["image_id"], 77)
        self.assertEqual(entry["path"], "Branch/Leaf")

    def test_truncated_array_rejected(self):
        with self.assertRaises(ValueError):
            module.entries_from_dump(dump().replace("int size = 1", "int size = 2"))

    def fixture(self, root, image=0, file=0):
        source = root / "source"
        source.mkdir()
        (source / "PDAData.txt").write_text(dump(image=image, file=file))
        (source / "assets.xml").write_text(
            "<Assets><Asset><Name>PDAData</Name><Source>scene</Source></Asset></Assets>"
        )
        textures = root / "textures"
        textures.mkdir()
        (textures / "assets.xml").write_text(
            "<Assets><Asset><Name>Test</Name><Source>scene</Source><PathID>77</PathID><Type>Texture2D</Type></Asset></Assets>"
        )
        lang = root / "language.json"
        lang.write_text(
            json.dumps(
                {
                    "Ency_Synthetic": "Example",
                    "EncyDesc_Synthetic": "An example.",
                    "EncyPath_Branch": "Parent",
                    "EncyPath_Branch/Leaf": "Child",
                }
            )
        )
        return source / "PDAData.txt", textures, lang, root / "output"

    def test_localized_category_and_no_image(self):
        with tempfile.TemporaryDirectory() as t:
            result = module.extract(*self.fixture(Path(t)))
            self.assertEqual(result["entries"][0]["category"], ["Parent", "Child"])
            self.assertNotIn("image", result["entries"][0])

    def test_decoded_image_copied_and_verified(self):
        from PIL import Image

        with tempfile.TemporaryDirectory() as t:
            args = self.fixture(Path(t), image=77)
            Image.new("RGB", (3, 2)).save(args[1] / "Test @77.png")
            result = module.extract(*args)
            image = args[3] / result["entries"][0]["image"]
            with Image.open(image) as decoded:
                self.assertEqual(decoded.size, (3, 2))
            self.assertEqual(image.parent.name, "encyclopedia-images")

    def test_external_file_pointer_rejected(self):
        with tempfile.TemporaryDirectory() as t:
            with self.assertRaisesRegex(ValueError, "External image"):
                module.extract(*self.fixture(Path(t), image=77, file=1))

    def test_external_image_is_resolved_by_serialized_source_not_bare_pathid(self):
        from PIL import Image

        with tempfile.TemporaryDirectory() as t:
            args = self.fixture(Path(t), image=77, file=1)
            (args[1] / "source-links.json").write_text(
                json.dumps({"scene": ["referenced"]})
            )
            (args[1] / "assets.xml").write_text(
                "<Assets><Asset><Name>Wrong</Name><Source>unrelated</Source><PathID>77</PathID><Type>Texture2D</Type></Asset>"
                "<Asset><Name>Right</Name><Source>referenced</Source><PathID>77</PathID><Type>Texture2D</Type></Asset></Assets>"
            )
            Image.new("RGB", (1, 1)).save(args[1] / "Wrong @77.png")
            Image.new("RGB", (4, 3)).save(args[1] / "Right @77.png")
            result = module.extract(*args)
            with Image.open(args[3] / result["entries"][0]["image"]) as decoded:
                self.assertEqual(decoded.size, (4, 3))

    def test_wrong_source_pathid_rejected(self):
        with tempfile.TemporaryDirectory() as t:
            args = self.fixture(Path(t), image=77)
            (args[1] / "assets.xml").write_text(
                "<Assets><Asset><Name>Test</Name><Source>other</Source><PathID>77</PathID><Type>Texture2D</Type></Asset></Assets>"
            )
            with self.assertRaisesRegex(ValueError, "same-source"):
                module.extract(*args)

    def test_missing_localization_rejected(self):
        with tempfile.TemporaryDirectory() as t:
            args = self.fixture(Path(t))
            args[2].write_text("{}")
            with self.assertRaisesRegex(ValueError, "localization"):
                module.extract(*args)


    def test_json_comments_do_not_strip_urls(self):
        with tempfile.TemporaryDirectory() as t:
            path = Path(t) / "lang"
            path.write_text('{//comment\n"url":"https://example.invalid/"/*block*/}')
            self.assertEqual(module.jsonc(path)["url"], "https://example.invalid/")


if __name__ == "__main__":
    unittest.main()
