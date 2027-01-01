"""Material binding extraction: slot/colour priority, loud unresolved."""

import json
import tempfile
import unittest
from pathlib import Path

from extract_model_textures import material_bindings


def tex_env(path_id, file_id=1, scale=(1, 1), offset=(0, 0)):
    return {
        "m_Texture": {"m_FileID": file_id, "m_PathID": path_id},
        "m_Scale": {"X": scale[0], "Y": scale[1]},
        "m_Offset": {"X": offset[0], "Y": offset[1]},
    }


class MaterialBindingTests(unittest.TestCase):
    def bind(self, root, colors=(), envs=(), links=None, pointer=None):
        material = root / "material.json"
        material.write_text(
            json.dumps(
                {
                    "m_Name": "Panel",
                    "m_SavedProperties": {
                        "m_Colors": [
                            {"Key": key, "Value": value} for key, value in colors
                        ],
                        "m_TexEnvs": [
                            {"Key": key, "Value": value} for key, value in envs
                        ],
                    },
                }
            ),
            encoding="utf-8",
        )
        model = root / "model.bin"
        model.write_bytes(b"model")
        assets = [(7, "Material", "Material", "CAB-source", material)]
        surface = [
            {
                "material": pointer
                if pointer is not None
                else {"m_FileID": 0, "m_PathID": 7},
                "source": "CAB-source",
                "uv": [0.0, 0.0],
            }
        ]
        return material_bindings(
            assets,
            links if links is not None else {("CAB-source", 1): "CAB-textures"},
            surface,
            model,
        )

    def test_main_texture_slot_is_used(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.bind(
                Path(tmp),
                envs=[("_MainTexture", tex_env(42, scale=(2, 3), offset=(0.5, 0.25)))],
            )
            material = result["materials"][0]
            self.assertFalse(result["unresolved"])
            self.assertEqual(material["texture_id"], "42")
            self.assertEqual(material["texture_source"], "CAB-textures")
            self.assertEqual(material["scale"], [2, 3])
            self.assertEqual(material["offset"], [0.5, 0.25])

    def test_main_tex_wins_over_main_texture(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.bind(
                Path(tmp),
                envs=[
                    ("_MainTexture", tex_env(42)),
                    ("_MainTex", tex_env(43)),
                ],
            )
            self.assertEqual(result["materials"][0]["texture_id"], "43")

    def test_color_priority_ignores_saved_order(self):
        red = {"R": 1, "G": 0, "B": 0, "A": 0.5}
        blue = {"R": 0, "G": 0, "B": 1, "A": 1}
        for colors in (
            [("_Color", red), ("_BaseColor", blue)],
            [("_BaseColor", blue), ("_Color", red)],
        ):
            with tempfile.TemporaryDirectory() as tmp:
                result = self.bind(Path(tmp), colors=colors)
                self.assertEqual(result["materials"][0]["color"], [1, 0, 0, 0.5])
        with tempfile.TemporaryDirectory() as tmp:
            result = self.bind(Path(tmp), colors=[("_BaseColor", blue)])
            self.assertEqual(result["materials"][0]["color"], [0, 0, 1, 1])

    def test_unresolved_material_and_texture_source_are_loud(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.bind(Path(tmp), pointer={"m_FileID": 0, "m_PathID": 99})
            self.assertTrue(result["unresolved"])
        with tempfile.TemporaryDirectory() as tmp:
            result = self.bind(Path(tmp), pointer={})
            self.assertTrue(result["unresolved"])
        with tempfile.TemporaryDirectory() as tmp:
            result = self.bind(
                Path(tmp),
                envs=[("_MainTexture", tex_env(42, file_id=9))],
                links={},
            )
            self.assertTrue(result["unresolved"])
            self.assertEqual(result["materials"][0]["texture_id"], "42")
            self.assertEqual(result["materials"][0]["texture_source"], "")


if __name__ == "__main__":
    unittest.main()
