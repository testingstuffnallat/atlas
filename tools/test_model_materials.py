"""Authored opacity is separate from texture alpha used for surface properties."""

import tempfile, unittest
from pathlib import Path
import numpy as np
from PIL import Image
from model_materials import render_state
from extract_aurora_models import preview


class MaterialTests(unittest.TestCase):
    def test_unity_render_state(self):
        def doc(**values):
            return {
                "m_SavedProperties": {
                    "m_Floats": [dict(Key=k, Value=v) for k, v in values.items()]
                }
            }

        self.assertEqual(render_state(doc(_Mode=0))["alpha_mode"], 0)
        glass = render_state(doc(_Mode=3, _SrcBlend=1, _DstBlend=1, _ZWrite=0))
        self.assertEqual(glass["alpha_mode"], 2)
        self.assertFalse(glass["depth_write"])
        self.assertEqual(render_state(doc(_EnableCutOff=1, _Cutoff=0.3))["cutoff"], 0.3)
        # _Mode wins over stale flags/factors from an earlier mode.
        self.assertEqual(
            render_state(doc(_Mode=0, _EnableCutOff=1, _SrcBlend=5, _DstBlend=10))[
                "alpha_mode"
            ],
            0,
        )
        self.assertEqual(
            render_state(doc(_Mode=1, _SrcBlend=5, _DstBlend=10))["alpha_mode"], 1
        )
        self.assertEqual(
            render_state(doc(_Mode=2, _EnableCutOff=1))["alpha_mode"], 2
        )
        self.assertEqual(
            render_state(doc(_Mode=3, _EnableCutOff=1, _ZWrite=0))["alpha_mode"], 2
        )
        # Without _Mode the cutout flag, then blend factors, classify.
        self.assertEqual(render_state(doc(_EnableCutOff=1))["alpha_mode"], 1)
        self.assertEqual(
            render_state(doc(_SrcBlend=5, _DstBlend=10))["alpha_mode"], 2
        )
        self.assertEqual(render_state(doc())["alpha_mode"], 0)
        self.assertEqual(render_state(doc(_Mode=0))["material_version"], 4)
        # Cull mode must reach planner sidecars: reverse interior
        # polygons drawn two-sided plug window openings.
        self.assertEqual(render_state(doc(_Cull=1))["cull_mode"], 1)
        self.assertEqual(render_state(doc(_MyCullVariable=0))["cull_mode"], 0)
        self.assertEqual(render_state(doc())["cull_mode"], 2)

    def test_opaque_alpha_is_not_opacity_and_glass_composites(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            vertices = np.array(
                [[0, 0, 0], [2, 0, 0], [0, 0, 2], [0, 1, 0], [2, 1, 0], [0, 1, 2]],
                dtype=np.float32,
            )
            triangles = np.array([[0, 1, 2], [3, 4, 5]], dtype=np.uint32)
            binding = dict(
                uv=[[0, 0]] * 6,
                materials=[
                    dict(color=[1, 0, 0, 0], alpha_mode=0),
                    dict(color=[0, 0, 1, 0.5], alpha_mode=2, depth_write=False),
                ],
                batches=[
                    dict(start=0, count=3, material=0),
                    dict(start=3, count=3, material=1),
                ],
            )
            preview(
                vertices,
                triangles,
                binding,
                folder,
                folder / "p.png",
                [0, 0, 0, 2, 1, 2],
            )
            pixels = np.asarray(Image.open(folder / "p.png"))
            p = pixels[pixels[:, :, 3] > 0]
            self.assertTrue(len(p))
            self.assertTrue(np.all(p[:, 3] == 255))
            self.assertTrue(np.all((p[:, 0] > 100) & (p[:, 2] > 100)))
            binding["materials"][1] = dict(color=[0, 1, 0, 0], alpha_mode=1, cutoff=0.5)
            preview(
                vertices,
                triangles,
                binding,
                folder,
                folder / "p.png",
                [0, 0, 0, 2, 1, 2],
            )
            p = np.asarray(Image.open(folder / "p.png"))
            self.assertTrue(np.any(p[:, :, 0] == 255))
            self.assertFalse(np.any(p[:, :, 1] > 0))


if __name__ == "__main__":
    unittest.main()


class TechnicalMaterialTests(unittest.TestCase):
    def test_depth_masks_and_fake_light_volumes_are_not_visible_surfaces(self):
        self.assertTrue(
            render_state(
                {"m_Name": "DepthOnly", "m_Shader": {"Name": "Unlit/DepthOnly"}}
            )["hidden"]
        )
        self.assertTrue(
            render_state(
                {
                    "m_Name": "Light",
                    "m_Shader": {"Name": "UWE/Particles/WBOIT-FakeVolumetricLight"},
                }
            )["hidden"]
        )
        self.assertFalse(
            render_state({"m_Name": "White wall", "m_Shader": {"Name": "Standard"}})[
                "hidden"
            ]
        )
