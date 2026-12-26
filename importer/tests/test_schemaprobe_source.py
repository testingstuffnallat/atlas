"""SchemaProbe is top-level statements: locals declared in the fallthrough
mode share one declaration space with every earlier mode block, so a mode
block redeclaring one of those names is CS0136 and the helper does not
compile. No .NET SDK is available to these tests, so scan the source for
that exact collision class instead.
"""

import re
import unittest
from pathlib import Path

PROGRAM = Path(__file__).resolve().parents[1] / "SchemaProbe" / "Program.cs"

DECLARATION = re.compile(
    r"\b(?:using\s+)?var\s+([A-Za-z_]\w*)\s*="
    r"|^[ \t]*(?:uint\?|bool|string|IEnumerable<TypeDefinition>)\s+"
    r"([A-Za-z_]\w*)\s*(?:=|\()",
    re.MULTILINE,
)


def blank_strings_and_comments(source):
    """Replace string/char/comment contents with spaces, keeping newlines
    and length so brace depth and match offsets stay meaningful."""
    out = list(source)
    i = 0
    while i < len(source):
        pair = source[i : i + 2]
        if pair == "//":
            end = source.find("\n", i)
            end = len(source) if end < 0 else end
            for j in range(i, end):
                out[j] = " "
            i = end
        elif pair == "/*":
            end = source.find("*/", i + 2)
            end = len(source) if end < 0 else end + 2
            for j in range(i, end):
                if out[j] != "\n":
                    out[j] = " "
            i = end
        elif source[i] in "\"'":
            quote = source[i]
            j = i + 1
            while j < len(source):
                if source[j] == "\\":
                    j += 2
                    continue
                if source[j] == quote or source[j] == "\n":
                    break
                j += 1
            for k in range(i, min(j + 1, len(source))):
                if out[k] != "\n":
                    out[k] = " "
            i = j + 1
        else:
            i += 1
    return "".join(out)


def top_level_collisions(source):
    cleaned = blank_strings_and_comments(source)
    depths = []
    depth = 0
    for char in cleaned:
        depths.append(depth)
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
    top_level = {}
    nested = {}
    for match in DECLARATION.finditer(cleaned):
        name = match.group(1) or match.group(2)
        line = cleaned.count("\n", 0, match.start()) + 1
        target = top_level if depths[match.start()] == 0 else nested
        target.setdefault(name, []).append(line)
    collisions = []
    for name, lines in sorted(top_level.items()):
        if len(lines) > 1:
            collisions.append(f"{name} declared twice at top level: {lines}")
        if name in nested:
            collisions.append(
                f"{name} declared in a mode block at {nested[name]} "
                f"and at top level at {lines} (CS0136)"
            )
    return collisions


class SchemaProbeSourceTests(unittest.TestCase):
    def test_mode_blocks_do_not_redeclare_top_level_locals(self):
        source = PROGRAM.read_text(encoding="utf-8")
        self.assertEqual(top_level_collisions(source), [])

    def test_collision_detector_catches_the_console_commands_bug(self):
        buggy = (
            'if (args[0] == "--console-commands") {\n'
            " var resolver = new DefaultAssemblyResolver();\n"
            " using var assembly = Read(args[1], resolver);\n"
            " var decompiler = new CSharpDecompiler(args[1]);\n"
            " return;\n"
            "}\n"
            "var resolver = new DefaultAssemblyResolver();\n"
            "using var assembly = Read(args[0], resolver);\n"
            "var decompiler = new CSharpDecompiler(args[0]);\n"
        )
        collisions = top_level_collisions(buggy)
        self.assertEqual(len(collisions), 3)
        for name in ("resolver", "assembly", "decompiler"):
            self.assertTrue(any(c.startswith(name + " ") for c in collisions))


if __name__ == "__main__":
    unittest.main()
