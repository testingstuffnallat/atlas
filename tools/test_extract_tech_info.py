"""End-to-end fixture run of extract_tech_info.py.

The script is top-level, so it runs as a subprocess against a
minimal build tree: one metadata entity whose capability dump
actually contains a BreakableResource component file.  Fresh
imports only reached that branch once PathID dumps started
producing component files; before that the dumps were listing-only
and the branch never executed, hiding a wrong-argument crash
(``breakable_yield_ids`` was passed the component list instead of
the parsed breakable record, failing Technology Data with
"list indices must be integers or slices, not str").
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
MODULES = [
    "extract_tech_info.py",
    "game_layout.py",
    "breakable_resource.py",
    "tech_fragment.py",
    "dump_parse.py",
    "prefab_dump.py",
    "tech_sizes.py",
    "drillable_rules.py",
]

BREAKABLE_DUMP = """MonoBehaviour Base
\tList`1 prefabList
\t\t[0]
\t\t\tSInt32 prefabTechType = 11
\t\t\t\tfloat chance = 0.25
\t\t[1]
\t\t\tSInt32 prefabTechType = 12
\t\t\t\tfloat chance = 0.5
\tSInt32 defaultPrefabTechType = 13
\tSInt32 numChances = 1
\tSInt32 hitsToBreak = 3
"""


class ExtractTechInfoFixtureTests(unittest.TestCase):
    def run_extractor(self, root):
        base = root / "base"
        game = root / "game"
        for folder in (
            "tools",
            "data",
            "evidence",
            "work/main-scene",
            "work/inspection/textassets",
            "work/capability-prefabs/sandstonechunk",
            "work/capability-prefabs/tropicalplant6a",
        ):
            (base / folder).mkdir(parents=True)
        for module in MODULES:
            shutil.copy(TOOLS / module, base / "tools" / module)
        (base / "data/metadata.json").write_text(
            json.dumps(
                {
                    "types": [
                        {
                            "id": "chunk-1",
                            "prefab": "WorldEntities/SandstoneChunk.prefab",
                            "tech": "SandstoneChunk",
                        },
                        {
                            # Space-stem prefab: its bundle and dump
                            # folder are tropicalplant6a (spaces
                            # removed), so the host must resolve
                            # there and count as scanned.
                            "id": "plant-1",
                            "prefab": "WorldEntities/Doodads/Land/Tropical Plant 6a.prefab",
                            "tech": "",
                        },
                    ]
                }
            ),
            encoding="utf-8",
        )
        (base / "evidence/TechType.cs").write_text(
            "SandstoneChunk = 10\nGold = 11\nSilver = 12\nLead = 13\n",
            encoding="utf-8",
        )
        (base / "work/main-scene/PDAData.txt").write_text(
            "MonoBehaviour Base\n\tList`1 scanner\n\tList`1 other\n",
            encoding="utf-8",
        )
        (base / "work/inspection/textassets/TechData.txt").write_text(
            '{"entries": []}', encoding="utf-8"
        )
        dump = base / "work/capability-prefabs/sandstonechunk"
        (dump / "assets.xml").write_text(
            "<Assets><Asset><Name>BreakableResource</Name>"
            "<Type>MonoBehaviour</Type><PathID>100</PathID>"
            "<Source>fixture</Source></Asset></Assets>",
            encoding="utf-8",
        )
        (dump / "100.txt").write_text(BREAKABLE_DUMP, encoding="utf-8")
        plant = base / "work/capability-prefabs/tropicalplant6a"
        (plant / "assets.xml").write_text(
            "<Assets><Asset><Name>Tropical Plant 6a</Name>"
            "<Type>GameObject</Type><PathID>200</PathID>"
            "<Source>fixture</Source></Asset></Assets>",
            encoding="utf-8",
        )
        (base / "work/tech-bundles.json").write_text("{}", encoding="utf-8")

        language = game / "StreamingAssets/SNUnmanagedData/LanguageFiles"
        language.mkdir(parents=True)
        (language / "English.json").write_text(
            json.dumps({"Gold": "Gold", "Silver": "Silver ore", "Lead": "Lead"}),
            encoding="utf-8",
        )
        (game / "Managed").mkdir()
        (game / "Managed/Assembly-CSharp.dll").write_bytes(b"dll")
        (game / "resources.assets").write_bytes(b"assets")
        bundle = game / "StreamingAssets/aa/StandaloneOSX"
        bundle.mkdir(parents=True)
        (bundle / "main.unity_fixture.bundle").write_bytes(b"bundle")

        # Another test module points ATLAS_BUNDLE_DIR at its own
        # fixture at import time; this fixture is self-contained.
        env = dict(os.environ, ATLAS_GAME_ROOT=str(game))
        env.pop("ATLAS_BUNDLE_DIR", None)
        return subprocess.run(
            [sys.executable, str(base / "tools/extract_tech_info.py")],
            capture_output=True,
            text=True,
            env=env,
        ), base

    def test_breakable_component_in_dump_produces_possible_drops(self):
        with tempfile.TemporaryDirectory() as tmp:
            proc, base = self.run_extractor(Path(tmp))
            self.assertEqual(proc.returncode, 0, proc.stderr)
            result = json.loads(
                (base / "data/tech-info.json").read_text(encoding="utf-8")
            )
            entity = result["by_entity"]["chunk-1"]
            self.assertEqual(entity["Possible drops"], "Gold, Silver ore, Lead")
            self.assertEqual(
                entity["Drop chance parameters"],
                "Gold: 0.25; Silver ore: 0.5; fallback: Lead",
            )
            self.assertEqual(entity["Hits to break"], "3")
            coverage = result["fragment_placements"]
            self.assertEqual(coverage["hosts_total"], 2)
            self.assertEqual(coverage["hosts_scanned"], 2)
            self.assertEqual(coverage["unscanned_hosts"], [])
            self.assertTrue(coverage["coverage_complete"])


if __name__ == "__main__":
    unittest.main()
