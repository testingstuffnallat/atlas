"""Authored opacity is separate from texture alpha used for surface properties."""

import tempfile, unittest
from pathlib import Path
import numpy as np
from PIL import Image
from model_materials import guard_alpha_classification, render_state, technical_surface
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
        self.assertEqual(render_state(doc(_Mode=0))["material_version"], 5)
        # Authored classification inputs ride along for the alpha
        # guard; absence is recorded as None, not a default.
        stale = render_state(doc(_EnableCutOff=1, _Cutoff=0.3))
        self.assertIsNone(stale["authored_mode"])
        self.assertEqual(stale["authored_enable_cutoff"], 1.0)
        self.assertEqual(stale["authored_cutoff"], 0.3)
        authored = render_state(doc(_Mode=1))
        self.assertEqual(authored["authored_mode"], 1)
        self.assertIsNone(authored["authored_enable_cutoff"])
        self.assertIsNone(authored["authored_cutoff"])
        # Cull mode must reach planner sidecars: reverse interior
        # polygons drawn two-sided plug window openings.
        self.assertEqual(render_state(doc(_Cull=1))["cull_mode"], 1)
        self.assertEqual(render_state(doc(_MyCullVariable=0))["cull_mode"], 0)
        self.assertEqual(render_state(doc())["cull_mode"], 2)

    def test_x_prefixed_fx_materials_and_renderers_are_hidden(self):
        # The x_ prefix is the game's FX convention generally, on the
        # material or on the renderer GameObject carrying it.
        self.assertTrue(technical_surface("x_glow"))
        self.assertTrue(technical_surface("Hull", "Standard", "x_glow"))
        self.assertTrue(technical_surface("X_LightCone", go_name="Cone"))
        self.assertFalse(technical_surface("Hull", "Standard", "Fabricator"))
        self.assertFalse(technical_surface("extra_glass", "Standard", "Window"))
        hidden = render_state({"m_Name": "x_hologram", "m_SavedProperties": {}})
        self.assertTrue(hidden["hidden"])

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


class AlphaGuardTests(unittest.TestCase):
    """A classification discarding every sampled fragment is reclassified."""

    def texture(self, folder, alphas):
        # One row of pixels with the given alpha values.
        image = Image.new("RGBA", (len(alphas), 1))
        image.putdata([(200, 200, 200, alpha) for alpha in alphas])
        path = folder / "texture.png"
        image.save(path)
        return path

    def doc(self, material, batches_uv):
        uv = []
        batches = []
        for rows in batches_uv:
            batches.append(
                dict(start=len(uv), count=len(rows), material=0)
            )
            uv.extend(rows)
        return dict(uv=uv, materials=[material], batches=batches)

    def stale_cutout(self, **overrides):
        material = dict(
            material_name="scanner_console",
            color=[1, 1, 1, 1],
            alpha_mode=1,
            cutoff=0.5,
            blend_src=1,
            blend_dst=0,
            depth_write=True,
            premultiply=False,
            cull_mode=2,
            authored_mode=None,
            authored_enable_cutoff=1.0,
            authored_cutoff=0.5,
        )
        material.update(overrides)
        return material

    def test_stale_cutout_discarding_everything_becomes_opaque(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            # Texture alpha is smoothness here: never reaches 0.5.
            image = self.texture(folder, [26, 26])
            doc = self.doc(
                self.stale_cutout(), [[[0.25, 0.5], [0.75, 0.5], [0.5, 0.5]]]
            )
            changed = guard_alpha_classification(doc, lambda material: image)
            self.assertEqual(changed, 1)
            self.assertEqual(doc["batches"][0]["material"], 1)
            clone = doc["materials"][1]
            self.assertEqual(clone["alpha_mode"], 0)
            self.assertTrue(clone["depth_write"])
            source = clone["source_policy"]
            self.assertIsNone(source["_Mode"])
            self.assertEqual(source["_EnableCutOff"], 1.0)
            self.assertEqual(source["_Cutoff"], 0.5)
            self.assertEqual(source["alpha_mode"], 1)
            self.assertAlmostEqual(source["sampled_alpha_max"], 26 / 255)
            # Authored provenance is stripped from emitted materials.
            for material in doc["materials"]:
                self.assertNotIn("authored_mode", material)

    def test_genuine_decal_batch_is_preserved_beside_reclassified_batch(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            # Left half opaque decal, right half transparent.
            image = self.texture(folder, [255, 0])
            doc = self.doc(
                self.stale_cutout(material_name="submarine_decal_02"),
                [
                    [[0.25, 0.5]] * 3,
                    [[0.75, 0.5]] * 3,
                ],
            )
            changed = guard_alpha_classification(doc, lambda material: image)
            self.assertEqual(changed, 1)
            # Decal batch keeps the authored cutout material exactly.
            self.assertEqual(doc["batches"][0]["material"], 0)
            self.assertEqual(doc["materials"][0]["alpha_mode"], 1)
            self.assertNotIn("source_policy", doc["materials"][0])
            self.assertEqual(doc["materials"][doc["batches"][1]["material"]]["alpha_mode"], 0)

    def test_authored_blend_decides_opaque_or_blended(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            image = self.texture(folder, [76])  # alpha ~0.3
            # Cutout below cutoff but authored alpha blend: blended.
            doc = self.doc(
                self.stale_cutout(blend_src=5, blend_dst=10), [[[0.5, 0.5]] * 3]
            )
            guard_alpha_classification(doc, lambda material: image)
            clone = doc["materials"][doc["batches"][0]["material"]]
            self.assertEqual(clone["alpha_mode"], 2)
            self.assertFalse(clone["premultiply"])
            # Blended with near-zero sampled alpha: opaque, or it
            # still discards everything.
            empty = self.texture(folder, [0])
            doc = self.doc(
                self.stale_cutout(
                    alpha_mode=2, blend_src=5, blend_dst=10, depth_write=False
                ),
                [[[0.5, 0.5]] * 3],
            )
            guard_alpha_classification(doc, lambda material: empty)
            clone = doc["materials"][doc["batches"][0]["material"]]
            self.assertEqual(clone["alpha_mode"], 0)
            self.assertTrue(clone["depth_write"])

    def test_additive_glass_and_volumes_are_not_made_opaque(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            empty = self.texture(folder, [0])
            for material in (
                # Additive hologram: RGB-driven, alpha is not opacity.
                self.stale_cutout(alpha_mode=2, blend_src=1, blend_dst=1),
                # Tint-opacity glass pane.
                self.stale_cutout(
                    material_name="Base_window_glass",
                    alpha_mode=2,
                    blend_src=5,
                    blend_dst=10,
                    color=[1, 1, 1, 0.1],
                ),
                # Flood volume, near-invisible by design.
                self.stale_cutout(
                    material_name="x_BaseWaterFog",
                    alpha_mode=2,
                    blend_src=5,
                    blend_dst=10,
                ),
                self.stale_cutout(hidden=True),
            ):
                doc = self.doc(material, [[[0.5, 0.5]] * 3])
                changed = guard_alpha_classification(doc, lambda m: empty)
                self.assertEqual(changed, 0, material["material_name"])
                self.assertEqual(len(doc["materials"]), 1)
            # Glass classified cutout becomes blended, never opaque.
            doc = self.doc(
                self.stale_cutout(material_name="Base_window_glass"),
                [[[0.5, 0.5]] * 3],
            )
            guard_alpha_classification(doc, lambda m: empty)
            clone = doc["materials"][doc["batches"][0]["material"]]
            self.assertEqual(clone["alpha_mode"], 2)

    def test_colour_alpha_and_uv_transform_are_sampled(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            opaque = self.texture(folder, [255, 0])
            # Colour alpha multiplies texture alpha: 1 * 0.2 < 0.5.
            doc = self.doc(
                self.stale_cutout(color=[1, 1, 1, 0.2]), [[[0.25, 0.5]] * 3]
            )
            guard_alpha_classification(doc, lambda m: opaque)
            self.assertEqual(
                doc["materials"][doc["batches"][0]["material"]]["alpha_mode"], 0
            )
            # Offset moves the sample into the transparent half.
            doc = self.doc(
                self.stale_cutout(offset=[0.5, 0.0]), [[[0.25, 0.5]] * 3]
            )
            guard_alpha_classification(doc, lambda m: opaque)
            self.assertEqual(
                doc["materials"][doc["batches"][0]["material"]]["alpha_mode"], 0
            )
            # Untextured cutout below its cutoff from colour alone.
            doc = self.doc(
                self.stale_cutout(color=[1, 1, 1, 0.2]), [[[0.25, 0.5]] * 3]
            )
            guard_alpha_classification(doc, lambda m: None)
            self.assertEqual(
                doc["materials"][doc["batches"][0]["material"]]["alpha_mode"], 0
            )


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
