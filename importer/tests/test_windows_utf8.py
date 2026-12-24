"""Exercise non-ANSI game text under Windows-style cp1252 defaults."""

import ast
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
import test_encyclopedia as encyclopedia_tests
import extract_recipes

READ = Path.read_text
WRITE = Path.write_text


def ansi_read(path, encoding=None, errors=None):
    return READ(path, encoding=encoding or "cp1252", errors=errors)


def ansi_write(path, data, encoding=None, errors=None, newline=None):
    return WRITE(
        path, data, encoding=encoding or "cp1252", errors=errors, newline=newline
    )


class WindowsUtf8Tests(unittest.TestCase):
    def test_encyclopedia_preserves_subscripts_and_non_latin_text(self):
        with tempfile.TemporaryDirectory() as temporary:
            args = encyclopedia_tests.EncyclopediaTests().fixture(Path(temporary))
            language = {
                "Ency_Synthetic": "CO₂ coral – 珊瑚",
                "EncyDesc_Synthetic": "温度 25°C × 2",
                "EncyPath_Branch": "生物",
                "EncyPath_Branch/Leaf": "Flora",
            }
            args[2].write_bytes(
                b"\xef\xbb\xbf"
                + json.dumps(language, ensure_ascii=False).encode("utf-8")
            )
            with (
                patch.object(Path, "read_text", ansi_read),
                patch.object(Path, "write_text", ansi_write),
            ):
                encyclopedia_tests.module.extract(*args)
            actual = json.loads((args[3] / "encyclopedia.json").read_bytes())
            self.assertEqual(actual["entries"][0]["title"], language["Ency_Synthetic"])
            self.assertEqual(
                actual["entries"][0]["body"], language["EncyDesc_Synthetic"]
            )
            self.assertEqual(actual["entries"][0]["category"][0], "生物")

    def test_recipes_cli_writes_utf8_with_ansi_defaults(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "tech").write_bytes(
                json.dumps(
                    {
                        "entries": [
                            {
                                "techType": 2,
                                "ingredients": [{"techType": 1, "amount": 1}],
                            }
                        ]
                    }
                ).encode("utf-8")
            )
            (root / "enum").write_bytes(b"Raw = 1,\nMade = 2,\n")
            (root / "craft").write_bytes(b"TechCategory.Resources,\nTechType.Made,\n")
            (root / "lang").write_bytes(
                json.dumps(
                    {"Raw": "珊瑚", "Made": "CO₂ filter × 2"}, ensure_ascii=False
                ).encode("utf-8")
            )
            argv = [
                "extract_recipes",
                "--tech-data",
                str(root / "tech"),
                "--enum",
                str(root / "enum"),
                "--craft-data",
                str(root / "craft"),
                "--language",
                str(root / "lang"),
                "--output",
                str(root / "recipes.json"),
            ]
            with (
                patch.object(sys, "argv", argv),
                patch.object(Path, "read_text", ansi_read),
                patch.object(Path, "write_text", ansi_write),
            ):
                extract_recipes.main()
            actual = json.loads((root / "recipes.json").read_bytes())
            self.assertEqual(
                next(row["name"] for row in actual if row["id"] == "made"),
                "CO₂ filter × 2",
            )

    def test_all_import_file_writers_and_readers_choose_an_encoding(self):
        missing = []
        for folder in ["tools", "importer", "distribution"]:
            for path in (ROOT / folder).rglob("*.py"):
                if "tests" in path.parts or path.name.startswith("test_"):
                    continue
                for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
                    if not isinstance(node, ast.Call) or not isinstance(
                        node.func, ast.Attribute
                    ):
                        continue
                    name = node.func.attr
                    if name not in ("read_text", "write_text"):
                        continue
                    positional = 1 if name == "read_text" else 2
                    if len(node.args) < positional and not any(
                        k.arg in ("encoding", None) for k in node.keywords
                    ):
                        missing.append(f"{path.relative_to(ROOT)}:{node.lineno}")
        self.assertEqual(
            missing, [], "Implicit platform encodings: " + ", ".join(missing)
        )


if __name__ == "__main__":
    unittest.main()
