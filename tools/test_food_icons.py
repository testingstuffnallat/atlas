"""Authored miniature sprites verify icon coverage beyond recipe membership."""

import json
from pathlib import Path
import tempfile
import unittest
from PIL import Image
from extract_crafting_icons import export_atlas_icons, missing_recipe_icons


class IconCoverageTests(unittest.TestCase):
    def test_raw_food_and_seed_icons_are_kept_without_recipes(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            source = root / "sprites"
            source.mkdir()
            output = root / "out"
            output.mkdir()
            names = ["CookedFish", "RawFish", "PlantSeed"]
            xml = "<Assets>"
            for i, name in enumerate(names):
                xml += f"<Asset><Type>Sprite</Type><Name>{name}</Name><PathID>{i}</PathID><Container>Assets/Items.spriteatlas</Container></Asset>"
                Image.new("RGBA", (2, 2), (10 + i, 100, 40, 255)).save(
                    source / f"{name} @{i}.png"
                )
            (source / "assets.xml").write_text(xml + "</Assets>", encoding="utf-8")
            index = export_atlas_icons(source, output)
            recipes = [{"tech_type": "CookedFish"}]
            self.assertEqual(missing_recipe_icons(recipes, index), [])
            self.assertEqual(set(index), {name.casefold() for name in names})
            self.assertEqual(
                json.loads((output / "crafting-icons.json").read_text()), index
            )
            self.assertTrue(all((output / path).is_file() for path in index.values()))
            self.assertNotIn("icon", recipes[0])


if __name__ == "__main__":
    unittest.main()
