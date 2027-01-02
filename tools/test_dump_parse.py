import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from dump_parse import dump_scalar, jsonc, numeric_scalar
from tech_fragment import dump_components
from prefab_dump import dump_scanned, prefab_stem


class PrefabStemTests(unittest.TestCase):
    def test_spaces_removed_parens_underscores_kept(self):
        # Bundle filenames remove spaces from the prefab stem;
        # parentheses and underscores survive (real examples:
        # tropicalplant6a, cavesentrance(sphere), fern01).
        self.assertEqual(
            prefab_stem("WorldEntities/Doodads/Land/Tropical Plant 6a.prefab"),
            "tropicalplant6a",
        )
        self.assertEqual(
            prefab_stem("WorldEntities/Environment/Caves Entrance (Sphere).prefab"),
            "cavesentrance(sphere)",
        )
        self.assertEqual(prefab_stem("Fern 01.prefab"), "fern01")
        self.assertEqual(
            prefab_stem("WorldEntities/Aquarium_Platform_Uplight1.prefab"),
            "aquarium_platform_uplight1",
        )

    def test_already_normal_stem_unchanged(self):
        self.assertEqual(prefab_stem("SandstoneChunk.prefab"), "sandstonechunk")
        self.assertEqual(prefab_stem("drillableprecursorioncrystal"), "drillableprecursorioncrystal")


class DumpParseTests(unittest.TestCase):
    def test_jsonc_strips_comments_not_strings(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "x.json"
            path.write_text('{"a": "http://x", /* c */ "b": 1} // tail')
            self.assertEqual(jsonc(path), {"a": "http://x", "b": 1})

    def test_numeric_scalar_variants(self):
        text = "float damage = 2.5\nSInt32 count = 3\n"
        self.assertEqual(numeric_scalar(text, "damage"), 2.5)
        self.assertIsNone(numeric_scalar(text, "missing"))
        self.assertEqual(
            numeric_scalar(text, "count", types=("float", "SInt32"), required=True),
            3.0,
        )
        with self.assertRaises(ValueError):
            numeric_scalar(text, "missing", required=True)

    def test_dump_scalar_variants_preserve_old_semantics(self):
        text = '\tint type = 7\n\tfloat ratio = 1.5\n\tbool on = True\n\tstring name = "Peeper"\n'
        # extract_tech_info variant: floats decode.
        self.assertEqual(dump_scalar(text, "ratio", floats=True), 1.5)
        # extract_object_capabilities variant: floats stay strings.
        self.assertEqual(dump_scalar(text, "ratio", floats=False), "1.5")
        self.assertEqual(dump_scalar(text, "type"), 7)
        self.assertIs(dump_scalar(text, "on"), True)
        self.assertEqual(dump_scalar(text, "name"), "Peeper")
        self.assertIsNone(dump_scalar(text, "missing"))
        # extract_encyclopedia_details variant: JSON values, trailing f.
        details = "  float value = 2.5f\n  int mode = 1\n"
        self.assertEqual(
            dump_scalar(details, "value", indent=r"\s*", json_values=True), 2.5
        )
        self.assertEqual(
            dump_scalar(details, "mode", indent=r"\s*", json_values=True), 1
        )


class DumpComponentsTests(unittest.TestCase):
    def test_batched_nested_naming_resolves_components(self):
        # Batched dumps nest files and name them
        # "<name> @<pathID>.txt"; resolving only flat numeric
        # names dropped nearly every component.
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            nested = folder / "source"
            nested.mkdir()
            (nested / "TechFragment @42.txt").write_text("fragment dump")
            (folder / "7.txt").write_text("tag dump")
            (folder / "assets.xml").write_text(
                "<Assets>"
                "<Asset><Name>TechFragment</Name><Type>MonoBehaviour</Type>"
                "<PathID>42</PathID><Source>s</Source></Asset>"
                "<Asset><Name>TechTag</Name><Type>MonoBehaviour</Type>"
                "<PathID>7</PathID><Source>s</Source></Asset>"
                "<Asset><Name>Missing</Name><Type>MonoBehaviour</Type>"
                "<PathID>9</PathID><Source>s</Source></Asset>"
                "</Assets>"
            )
            components, unresolved, indexed = dump_components(folder)
            self.assertTrue(indexed)
            self.assertEqual(
                [(name, text) for name, _id, _p, text in components],
                [("TechFragment", "fragment dump"), ("TechTag", "tag dump")],
            )
            self.assertEqual(unresolved, ["Missing"])

    def test_virtual_asset_index_and_missing_index(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            component = folder / "c.txt"
            component.write_text("body")
            (folder / "asset-index.json").write_text(
                json.dumps(
                    [["42", "TechFragment", "MonoBehaviour", "s", str(component)]]
                )
            )
            components, unresolved, indexed = dump_components(folder)
            self.assertTrue(indexed)
            self.assertEqual(components[0][0], "TechFragment")
            self.assertEqual(unresolved, [])
            empty = folder / "empty"
            empty.mkdir()
            self.assertEqual(dump_components(empty), ([], [], False))


if __name__ == "__main__":
    unittest.main()


class DumpScannedTests(unittest.TestCase):
    def write(self, folder, entries, files=()):
        folder.mkdir(parents=True)
        body = "".join(
            "<Asset><Name>{}</Name><Type>{}</Type>"
            "<PathID>{}</PathID><Source>CAB-x</Source></Asset>".format(*e)
            for e in entries
        )
        (folder / "assets.xml").write_text(f"<Assets>{body}</Assets>")
        for name in files:
            (folder / name).write_text("MonoBehaviour Base\n")
        return folder

    def test_listing_only_is_not_scanned(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = self.write(
                Path(tmp) / "d", [("TechTag", "MonoBehaviour", 2)]
            )
            self.assertFalse(dump_scanned(folder))

    def test_no_monobehaviour_listing_is_scanned(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = self.write(
                Path(tmp) / "d", [("authored", "GameObject", 1)]
            )
            self.assertTrue(dump_scanned(folder))

    def test_exported_component_is_scanned(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = self.write(
                Path(tmp) / "d",
                [("TechTag", "MonoBehaviour", 2)],
                files=["2.txt"],
            )
            self.assertTrue(dump_scanned(folder))

    def test_empty_and_corrupt_are_not_scanned(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "d"
            folder.mkdir()
            (folder / "assets.xml").write_text("<Assets></Assets>")
            self.assertFalse(dump_scanned(folder))
            (folder / "assets.xml").write_text("<Assets><Asset>")
            self.assertFalse(dump_scanned(folder))
            self.assertFalse(dump_scanned(Path(tmp) / "missing"))

    def test_virtual_index_variants(self):
        import json

        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "d"
            folder.mkdir()
            component = folder / "2.txt"
            rows = [[2, "TechTag", "MonoBehaviour", "CAB-x", str(component)]]
            (folder / "asset-index.json").write_text(json.dumps(rows))
            self.assertFalse(dump_scanned(folder))
            component.write_text("MonoBehaviour Base\n")
            self.assertTrue(dump_scanned(folder))
            rows = [[1, "authored", "GameObject", "CAB-x", ""]]
            (folder / "asset-index.json").write_text(json.dumps(rows))
            self.assertTrue(dump_scanned(folder))
