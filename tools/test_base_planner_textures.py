"""Synthetic material bindings verify mesh assembly without requiring game files."""

import hashlib
import json
from pathlib import Path
import struct
import tempfile
import unittest
from base_planner_textures import write_bindings, combine_materials, planner_material


class PlannerTextureTests(unittest.TestCase):
    def model(self, path, count=3):
        path.write_bytes(
            b"ATLAS3D1"
            + struct.pack("<II6f", 0, count, *([0.0] * 6))
            + struct.pack("<" + "I" * count, *([0] * count))
        )
        return path

    def binding(self, path):
        write_bindings(
            path,
            dict(
                schema_version=1,
                uv=[[0, 0], [1, 0], [0, 1]],
                materials=[
                    dict(
                        color=[1, 1, 1, 0.4],
                        alpha_mode=2,
                        depth_write=False,
                        texture_id="17",
                        texture_source="source",
                    )
                ],
                batches=[dict(start=0, count=3, material=0)],
            ),
            ["bundle"],
        )

    def test_assembly_keeps_corner_uv_alpha_and_ranges(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            part = self.model(root / "part.bin")
            self.binding(part)
            combined = self.model(root / "combined.bin", 6)
            combine_materials([(part, [0, 0, 0], 0), (part, [1, 0, 0], 90)], combined)
            doc = json.loads(combined.with_suffix(".materials.json").read_text())
            self.assertEqual(len(doc["uv"]), 6)
            self.assertEqual(doc["materials"][1]["alpha_mode"], 2)
            self.assertFalse(doc["materials"][1]["depth_write"])
            self.assertEqual(
                doc["batches"],
                [
                    dict(start=0, count=3, material=0),
                    dict(start=3, count=3, material=1),
                ],
            )
            self.assertEqual(
                doc["mesh_sha256"], hashlib.sha256(combined.read_bytes()).hexdigest()
            )
            self.assertEqual(doc["bundles"], ["bundle"])

    def test_native_additive_glass_uses_tint_opacity_in_simple_preview(self):
        glass = dict(
            material_name="Base_interior_window_side_01_glass",
            color=[1, 1, 1, 0.1],
            alpha_mode=2,
            blend_src=1,
            blend_dst=1,
            depth_write=False,
            premultiply=False,
        )
        preview = planner_material(glass)
        self.assertEqual((preview["blend_src"], preview["blend_dst"]), (5, 10))
        self.assertEqual(preview["color"][3], 0.1)
        self.assertEqual(preview["source_policy"]["blend_src"], 1)
        self.assertNotIn("source_policy", glass)
        # Authored cull and alpha are preserved exactly.
        opaque = planner_material(
            dict(glass, color=[1, 1, 1, 0.5], cull_mode=2)
        )
        self.assertEqual(opaque["cull_mode"], 2)
        self.assertEqual(opaque["color"][3], 0.5)
        self.assertEqual(opaque["source_policy"]["cull_mode"], 2)
        # Shader-identified glass counts; frames and waterfix do not.
        self.assertNotIn(
            "cull_mode",
            planner_material(
                dict(material_name="pane", shader_name="UWE/Glass")
            ),
        )
        self.assertNotIn(
            "cull_mode",
            planner_material(dict(material_name="Base_window_glass_frame")),
        )

    def test_blended_glass_does_not_use_stale_cutout_flag(self):
        glass = dict(
            material_name="Base_exterior_Moon_Pool_glass",
            alpha_mode=1,
            blend_src=5,
            blend_dst=10,
            color=[0.08, 0.15, 0.33, 0.4],
            cutoff=0.5,
        )
        preview = planner_material(glass)
        self.assertEqual(preview["alpha_mode"], 2)
        self.assertFalse(preview["depth_write"])
        self.assertEqual(preview["source_policy"]["alpha_mode"], 1)

    def test_additive_alpha_blend_uses_ordinary_compositing(self):
        hologram = dict(
            material_name="hologram",
            alpha_mode=2,
            blend_src=1,
            blend_dst=1,
            depth_write=True,
            color=[0.2, 0.8, 1.0, 0.4],
        )
        preview = planner_material(hologram)
        self.assertEqual((preview["blend_src"], preview["blend_dst"]), (5, 10))
        self.assertTrue(preview["depth_write"])
        self.assertEqual(preview["color"], hologram["color"])
        self.assertEqual(preview["source_policy"]["blend_src"], 1)
        self.assertNotIn("source_policy", hologram)
        # Other alpha-blend equations and non-blended modes are exact.
        premultiplied = dict(hologram, blend_dst=10, premultiply=True)
        self.assertEqual(planner_material(premultiplied), premultiplied)
        cutout = dict(hologram, alpha_mode=1)
        self.assertEqual(planner_material(cutout), cutout)
        opaque = dict(hologram, alpha_mode=0)
        self.assertEqual(planner_material(opaque), opaque)

    def test_guard_source_policy_survives_glass_approximation(self):
        # The alpha guard reclassified a stale cutout glass batch to
        # blended and recorded the authored inputs; the glass
        # preview approximation must not overwrite that provenance.
        glass = dict(
            material_name="Base_window_glass",
            color=[1, 1, 1, 0.1],
            alpha_mode=2,
            blend_src=1,
            blend_dst=1,
            depth_write=False,
            premultiply=False,
            authored_mode=None,
            source_policy=dict(
                alpha_mode=1, _Mode=None, _EnableCutOff=1.0, _Cutoff=0.5
            ),
        )
        preview = planner_material(glass)
        self.assertEqual((preview["blend_src"], preview["blend_dst"]), (5, 10))
        self.assertEqual(preview["source_policy"]["alpha_mode"], 1)
        self.assertIsNone(preview["source_policy"]["_Mode"])
        self.assertEqual(preview["source_policy"]["_EnableCutOff"], 1.0)
        self.assertEqual(preview["source_policy"]["blend_src"], 1)
        self.assertNotIn("authored_mode", preview)

    def test_decal_cutout_policy_is_preserved(self):
        decal = dict(
            material_name="submarine_decal_02",
            alpha_mode=1,
            blend_src=1,
            blend_dst=0,
            cutoff=0.5,
        )
        self.assertEqual(planner_material(decal), decal)

    def test_mismatching_geometry_rejects_binding(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            part = self.model(root / "part.bin")
            self.binding(part)
            part.write_bytes(part.read_bytes() + b"changed")
            with self.assertRaisesRegex(ValueError, "does not match"):
                combine_materials(
                    [(part, [0] * 3, 0)], self.model(root / "combined.bin")
                )


if __name__ == "__main__":
    unittest.main()
