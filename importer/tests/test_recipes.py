import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    "extract_recipes", Path(__file__).resolve().parents[2] / "tools/extract_recipes.py"
)
recipes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(recipes)


class RecipesTests(unittest.TestCase):
    def extract(
        self,
        entries,
        category_source="TechCategory.Resources,\nTechType.Made,\nTechType.Cycle,",
    ):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "tech.txt").write_text(
                "// comment\n" + json.dumps(dict(entries=entries))
            )
            (root / "enum.cs").write_text("Raw = 1,\nMade = 2,\nCycle = 3,\nOld = 4,\nCookedFish = 5,\nCuredFish = 6,\nSalt = 7,\n")
            (root / "craft.cs").write_text(category_source)
            (root / "lang.json").write_text(
                json.dumps(dict(Raw="Raw", Made="Made", Cycle="Cycle", Old="Made", CookedFish="Cooked Fish", CuredFish="Cured Fish", Salt="Salt"))
            )
            return recipes.extract(
                root / "tech.txt",
                root / "enum.cs",
                root / "craft.cs",
                root / "lang.json",
            )

    def test_batches_raw_dependencies_linked_outputs_and_cycles(self):
        result = self.extract(
            [
                dict(
                    techType=2,
                    craftAmount=4,
                    ingredients=[dict(techType=1, amount=1)],
                    linkedItems=[1],
                ),
                dict(techType=3, ingredients=[dict(techType=3, amount=1)]),
            ]
        )
        by = {item["id"]: item for item in result}
        self.assertEqual(set(by), {"made", "raw", "cycle"})
        self.assertEqual(by["cycle"]["recipe_issue"], "cyclic")
        self.assertEqual(by["made"]["output"], 4)
        self.assertEqual(by["made"]["ingredients"], [dict(item="raw", quantity=1)])
        self.assertEqual(by["made"]["linked_items"], ["Raw"])
        self.assertEqual(by["raw"]["category"], "Raw materials")
        self.assertFalse(by["made"]["legacy"])

    def test_duplicate_legacy_names_stay_plain(self):
        # No raw TechType parenthetical is baked into a duplicate
        # name, legacy or otherwise; the legacy flag and
        # tech_type exported alongside tell the rows apart.
        result = self.extract(
            [
                dict(techType=2, ingredients=[dict(techType=1, amount=1)]),
                dict(techType=4, ingredients=[dict(techType=1, amount=1)]),
            ]
        )
        by_id = {item["id"]: item for item in result}
        self.assertEqual(by_id["made"]["name"], "Made")
        self.assertFalse(by_id["made"]["legacy"])
        self.assertEqual(by_id["old"]["name"], "Made")
        self.assertTrue(by_id["old"]["legacy"])
        self.assertEqual(by_id["old"]["tech_type"], "Old")

    def test_below_zero_shaped_categories_are_not_legacy(self):
        # Exclusion set declared first, several dictionary entries on
        # one line, and indexer syntax: none of these may drop the
        # cooked/cured categories and misread current food as legacy.
        result = self.extract(
            [
                dict(techType=5, ingredients=[dict(techType=1, amount=1)]),
                dict(
                    techType=6,
                    ingredients=[
                        dict(techType=1, amount=1),
                        dict(techType=7, amount=1),
                    ],
                ),
                dict(techType=4, ingredients=[dict(techType=1, amount=1)]),
            ],
            "private static readonly HashSet<TechType> exclusionList = "
            "new HashSet<TechType> { TechType.Old };\n"
            "{ TechType.CookedFish, TechCategory.CookedFood }, "
            "{ TechType.Made, TechCategory.Resources },\n"
            "[TechType.CuredFish] = TechCategory.CuredFood,\n",
        )
        by = {item["id"]: item for item in result}
        self.assertEqual(by["cooked_fish"]["category"], "Cooked Food")
        self.assertFalse(by["cooked_fish"]["legacy"])
        self.assertEqual(by["cured_fish"]["category"], "Cured Food")
        self.assertFalse(by["cured_fish"]["legacy"])
        self.assertTrue(by["old"]["legacy"])

    def test_blacklisted_in_menu_and_uncategorised_are_legacy(self):
        # A station-menu listing does not keep a blacklisted recipe
        # current, and a recipe with no CraftData category is legacy.
        result = self.extract(
            [
                dict(techType=2, ingredients=[dict(techType=1, amount=1)]),
                dict(techType=4, ingredients=[dict(techType=1, amount=1)]),
                dict(techType=3, ingredients=[dict(techType=1, amount=1)]),
            ],
            "private static readonly HashSet<TechType> blacklist = "
            "new HashSet<TechType> { TechType.Old };\n"
            "{ TechType.Made, TechCategory.Resources }, "
            "{ TechType.Old, TechCategory.Resources },\n"
            "CraftTree.Type.Fabricator { TechType.Old, TechType.Made };\n",
        )
        by = {item["id"]: item for item in result}
        self.assertTrue(by["old"]["legacy"])
        self.assertTrue(by["old"]["blacklisted"])
        self.assertTrue(by["cycle"]["legacy"])
        self.assertFalse(by["made"]["legacy"])

    def test_duplicate_entries_and_missing_categories_fail(self):
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            self.extract([dict(techType=1), dict(techType=1)])
        with self.assertRaisesRegex(ValueError, "category"):
            self.extract([], "// no group metadata")


if __name__ == "__main__":
    unittest.main()
