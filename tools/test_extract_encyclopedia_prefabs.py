import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from extract_encyclopedia_prefabs import extract
from extract_model_textures import material_bindings


class EncyclopediaPrefabExtractTests(unittest.TestCase):
    def test_extract_fingerprints_schema_probe(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game = root / "game"
            bundles = game / "StreamingAssets/aa/StandaloneWindows64"
            bundles.mkdir(parents=True)
            (bundles / "dummy.bundle").write_bytes(b"bundle")
            unmanaged = game / "StreamingAssets/SNUnmanagedData"
            unmanaged.mkdir(parents=True)
            (unmanaged / "prefabs.db").write_bytes(struct.pack("<i", 0))
            (game / "Managed").mkdir()
            enttech = root / "EntTechData.txt"
            enttech.write_text("", encoding="utf-8")
            enum_path = root / "TechType.cs"
            enum_path.write_text("", encoding="utf-8")
            assetstudio = root / "AssetStudio.dll"
            assetstudio.write_bytes(b"assetstudio")
            schema_probe = root / "SchemaProbe.dll"
            schema_probe.write_bytes(b"schema-probe")

            result = extract(
                game,
                enttech,
                enum_path,
                assetstudio,
                schema_probe,
                "dotnet",
                root / "work",
                root / "output",
            )

            self.assertEqual(result["by_tech"], {})
            self.assertTrue(
                (root / "output/encyclopedia-prefab-data.json").is_file()
            )


class ModelTextureBindingTests(unittest.TestCase):
    def test_textured_material_records_texture_source_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            material = root / "material.json"
            material.write_text(
                json.dumps(
                    {
                        "m_SavedProperties": {
                            "m_Colors": [],
                            "m_TexEnvs": [
                                {
                                    "Key": "_MainTex",
                                    "Value": {
                                        "m_Texture": {
                                            "m_FileID": 1,
                                            "m_PathID": 42,
                                        },
                                        "m_Scale": {"X": 1, "Y": 1},
                                        "m_Offset": {"X": 0, "Y": 0},
                                    },
                                }
                            ],
                        }
                    }
                ),
                encoding="utf-8",
            )
            model = root / "model.bin"
            model.write_bytes(b"model")
            assets = [(7, "Material", "Material", "CAB-source", material)]
            surface = [
                {
                    "material": {"m_FileID": 0, "m_PathID": 7},
                    "source": "CAB-source",
                    "uv": [0.0, 0.0],
                }
            ]

            result = material_bindings(
                assets,
                {("CAB-source", 1): "CAB-textures"},
                surface,
                model,
            )

            self.assertEqual(
                result["materials"][0]["texture_source"], "CAB-textures"
            )
            self.assertEqual(result["materials"][0]["texture_id"], "42")


if __name__ == "__main__":
    unittest.main()
