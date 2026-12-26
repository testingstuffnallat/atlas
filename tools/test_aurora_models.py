"""Regression checks for OBJ material slots and projection depth/alpha."""

import tempfile, unittest
from pathlib import Path
import numpy as np
from PIL import Image
from extract_aurora_models import preview


class AuroraPreviewTests(unittest.TestCase):
    def test_highest_triangle_wins_and_empty_pixels_stay_transparent(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            vertices = np.array(
                [[0, 0, 0], [2, 0, 0], [0, 0, 2], [0, 1, 0], [2, 1, 0], [0, 1, 2]],
                dtype=np.float32,
            )
            triangles = np.array([[0, 1, 2], [3, 4, 5]], dtype=np.uint32)
            binding = dict(
                uv=[[0, 0]] * 6,
                materials=[dict(color=[1, 0, 0, 1]), dict(color=[0, 1, 0, 1])],
                batches=[
                    dict(start=0, count=3, material=0),
                    dict(start=3, count=3, material=1),
                ],
            )
            info = preview(
                vertices,
                triangles,
                binding,
                folder,
                folder / "preview.png",
                [0, 0, 0, 2, 1, 2],
            )
            pixels = np.asarray(Image.open(folder / "preview.png"))
            self.assertTrue(np.any(pixels[:, :, 3] == 0))
            self.assertTrue(np.any(pixels[:, :, 1] == 255))
            self.assertFalse(np.any(pixels[:, :, 0] == 255))
            self.assertEqual(info["bounds"], [0, 0, 2, 2])


if __name__ == "__main__":
    unittest.main()
