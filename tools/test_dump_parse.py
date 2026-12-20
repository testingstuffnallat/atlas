import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from dump_parse import dump_scalar, jsonc, numeric_scalar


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


if __name__ == "__main__":
    unittest.main()
