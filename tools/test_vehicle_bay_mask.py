"""Regression checks for same-size constructor display/mask confusion."""

import tempfile
import unittest
from pathlib import Path
from PIL import Image
from vehicle_bay_mask import read_mask, tech_type_names


class VehicleBayMaskTests(unittest.TestCase):
    def source(self, root, colour=False, path_id=42):
        (root / "assets.xml").write_text(
            f"<Assets><Asset><Name>ValidConstructorPlacementMask</Name><Type>Texture2D</Type><PathID>{path_id}</PathID><Source>CAB-constructor</Source></Asset></Assets>"
        )
        image = Image.new("RGB", (512, 512), "white")
        image.putpixel((0, 0), (0, 0, 0))
        image.putpixel((1, 0), (255, 255, 247))  # BC1 neutral-white quantization.
        if colour:
            image.putpixel((10, 10), (30, 170, 200))
        image.save(root / "ValidConstructorPlacementMask.png")

    def test_serialized_pointer_and_green_channel(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.source(root, path_id=101)
            _, mask, size, proof = read_mask(
                {"validCraftPositionMap": {"m_FileID": 0, "m_PathID": 101}}, root
            )
            self.assertEqual(size, (512, 512))
            self.assertEqual(mask[0], 0)
            self.assertEqual(sum(mask), 512 * 512 - 1)
            self.assertEqual(proof["texture_path_id"], 101)

    def test_display_pixels_rejected_even_with_mask_filename(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.source(root, colour=True)
            with self.assertRaisesRegex(ValueError, "coloured display artwork"):
                read_mask(
                    {"validCraftPositionMap": {"m_FileID": 0, "m_PathID": 42}}, root
                )

    def test_wrong_serialized_asset_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.source(root)
            with self.assertRaisesRegex(ValueError, "Cannot resolve"):
                read_mask(
                    {"validCraftPositionMap": {"m_FileID": 0, "m_PathID": 99}}, root
                )


    def test_tech_type_names_from_enum_evidence(self):
        names = tech_type_names(
            "public enum TechType\n{\n    None = 0,\n    Example = 42,\n}\n"
        )
        self.assertEqual(names, {0: "None", 42: "Example"})


if __name__ == "__main__":
    unittest.main()
