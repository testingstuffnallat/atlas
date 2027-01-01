"""Commands stage wiring: the teleport-table export must match.

The location tables are ScriptableObject assets named *CommandData
in the essentials Addressables bundle, not resources.assets. A
--filter-by-text TeleportCommandData dump matched nothing in every
import (the class name is not container text), and the empty export
was cached as success, so biome/goto accepted values silently never
appeared. These tests pin the export source and filter so that
cannot regress unnoticed.
"""

import json
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))

from lib import stages


class CommandsStageTests(unittest.TestCase):
    def run_stage(self, root):
        build = root / "build"
        game = root / "game"
        (game / "StreamingAssets/aa").mkdir(parents=True)
        (game / "StreamingAssets/aa/catalog.json").write_text("{}")
        helper = root / "SchemaProbe.dll"
        helper.write_bytes(b"")
        calls = {"asset": [], "run": [], "tool": []}

        def run(command, **kwargs):
            calls["run"].append(((command,), kwargs))
            if "--console-commands" in command:
                evidence = Path(command[-1])
                evidence.parent.mkdir(parents=True, exist_ok=True)
                evidence.write_text(
                    json.dumps(
                        {
                            "handlers": [
                                {
                                    "command": "create",
                                    "type": "CreateConsoleCommand",
                                    "source": (
                                        "string text = (string)n.data[0]; "
                                        "GameObject gameObject = prefabList[i]; "
                                        "string.Equals(gameObject.name, text)"
                                    ),
                                }
                            ]
                        }
                    )
                )

        importer = SimpleNamespace(
            build=build,
            game=game,
            bundles=game / "StreamingAssets/aa/StandaloneOSX",
            bundle=lambda prefix: game / f"{prefix}bundle",
            schema_probe_path=lambda: helper,
            asset=lambda *args, **kwargs: calls["asset"].append((args, kwargs)),
            run=run,
            tool=lambda *args, **kwargs: calls["tool"].append((args, kwargs)),
            args=SimpleNamespace(
                dotnet="dotnet",
                assetstudio=root / "assetstudio/AssetStudioModCLI.dll",
            ),
        )
        context = SimpleNamespace(
            importer=importer,
            seed_build_data=lambda: None,
            staging=lambda node_id: build / "staging" / node_id,
        )
        with patch.object(stages, "prepare_planning_context", return_value=None):
            stages.extract_commands(context, {"id": "section:command-rules"})
        return build, game, calls

    def test_teleport_export_filters_command_data_by_name(self):
        with tempfile.TemporaryDirectory() as temp:
            build, game, calls = self.run_stage(Path(temp))
        self.assertEqual(len(calls["asset"]), 2)
        args, kwargs = calls["asset"][0]
        self.assertEqual(args[0], game / "essentials.unity_bundle")
        self.assertEqual(args[1], build / "work/commands-teleport")
        options = args[2:]
        self.assertIn("--filter-by-name", options)
        # Location tables plus the prefab-array component the
        # handler evidence proves, with the asset list naming each
        # component's serialized file.
        self.assertEqual(
            options[options.index("--filter-by-name") + 1],
            "CommandData,CreateConsoleCommand",
        )
        self.assertEqual(
            options[options.index("--export-asset-list") + 1], "xml"
        )
        self.assertNotIn("--filter-by-text", options)
        self.assertTrue(kwargs.get("expect_nonempty"))
        # TechData is exported by this stage alone, so Commands
        # stays independently importable.
        techdata_args, _ = calls["asset"][1]
        self.assertEqual(techdata_args[0], game / "resources.assets")
        self.assertEqual(
            techdata_args[techdata_args.index("--filter-by-name") + 1],
            "TechData",
        )
        # Asset references resolve the prefab pointers' externals.
        run_commands = [call[0][0] for call in calls["run"]]
        self.assertTrue(
            any("--asset-references" in command for command in run_commands)
        )
        # The extractor reads only the teleport export for tables;
        # planning dumps never contained them.
        tool_args = calls["tool"][0][0]
        teleport_dirs = [
            tool_args[index + 1]
            for index, value in enumerate(tool_args)
            if value == "--teleport-data"
        ]
        self.assertEqual(teleport_dirs, [build / "work/commands-teleport"])
        # Key-domain tables come from the planning-context dumps,
        # language names from the language folder, tour names from
        # the phototours folder.
        key_dirs = [
            tool_args[index + 1]
            for index, value in enumerate(tool_args)
            if value == "--key-data"
        ]
        self.assertEqual(
            key_dirs,
            [build / "work/planning/0", build / "work/planning/1"],
        )
        self.assertEqual(
            tool_args[tool_args.index("--language-dir") + 1],
            game / "StreamingAssets/SNUnmanagedData/LanguageFiles",
        )
        self.assertEqual(
            tool_args[tool_args.index("--tours-dir") + 1],
            game / "StreamingAssets/SNUnmanagedData/phototours",
        )
        self.assertEqual(
            tool_args[tool_args.index("--techdata") + 1],
            build / "work/commands-techdata/TechData.txt",
        )
        self.assertEqual(
            tool_args[tool_args.index("--prefabs-db") + 1],
            game / "StreamingAssets/SNUnmanagedData/prefabs.db",
        )
        self.assertEqual(
            tool_args[tool_args.index("--bundle-dir") + 1],
            game / "StreamingAssets/aa/StandaloneOSX",
        )


class ContainerSizeStemTests(unittest.TestCase):
    def test_stems_by_game(self):
        # Guardrail: non-EntTech container hosts dump by stem in
        # both games, except the Subnautica-only Cyclops/escapepod
        # scenes Below Zero does not have.
        sn = stages._container_size_stems("subnautica")
        self.assertEqual(
            sn,
            [
                ("waterpark.prefab_", "BaseWaterPark"),
                ("waterparklarge.prefab_", "BaseWaterPark"),
                ("maproomfunctionality.prefab_", "BaseMapRoom"),
                ("filtrationmachine.prefab_", "BaseFiltrationMachine"),
                ("cyclops.unity_", "CyclopsLocker"),
                ("escapepod.unity_", "EscapePod"),
            ],
        )
        bz = stages._container_size_stems("below-zero")
        self.assertEqual(bz, sn[:4])


if __name__ == "__main__":
    unittest.main()
