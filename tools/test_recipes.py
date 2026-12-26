import json
import tempfile
import unittest
from pathlib import Path

from extract_recipes import extract


def run(craft_data):
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        (root / "tech.json").write_text(json.dumps({"entries": [
            {"techType": 1, "ingredients": [{"techType": 2, "amount": 1}]},
            {"techType": 3, "ingredients": [{"techType": 2, "amount": 1}]},
            {"techType": 4, "ingredients": [{"techType": 2, "amount": 1}]},
        ]}))
        (root / "enum.cs").write_text(
            "enum TechType {\n None = 0,\n Upgrade = 1,\n Part = 2,\n CutUpgrade = 3,\n Other = 4\n}"
        )
        (root / "craft.cs").write_text(craft_data)
        (root / "lang.json").write_text("{}")
        return {
            item["tech_type"]: item
            for item in extract(
                root / "tech.json", root / "enum.cs", root / "craft.cs", root / "lang.json"
            )
        }


CATEGORIES = """
Dictionary<TechType, TechCategory> techCategory = new() {
    { TechType.Upgrade, TechCategory.Workbench },
    { TechType.CutUpgrade, TechCategory.Workbench },
    { TechType.Other, TechCategory.Equipment },
};
"""


class CraftMenuTests(unittest.TestCase):
    def test_dictionary_trees_record_membership_not_category(self):
        items = run(CATEGORIES + """
Dictionary<CraftTree.Type, CraftTree> craftTrees = new() {
    { CraftTree.Type.Workbench, CraftTree.Create("Workbench",
        new CraftNode(TechType.Upgrade)) },
    { CraftTree.Type.Fabricator, CraftTree.Create("Root",
        new CraftNode(TechType.Other)) },
};
""")
        self.assertEqual(items["Upgrade"]["menus"], ["Workbench"])
        self.assertEqual(items["CutUpgrade"]["menus"], [])
        self.assertEqual(items["Other"]["menus"], ["Fabricator"])

    def test_switch_trees_and_trailing_dictionaries(self):
        items = run("""
CraftTree GetCraftTree(CraftTree.Type treeType) {
    switch (treeType) {
        case CraftTree.Type.Workbench:
            return CraftTree.Create("Workbench", new CraftNode(TechType.Upgrade));
        default:
            return CraftTree.Create("Root", new CraftNode(TechType.Other));
    }
}
""" + CATEGORIES)
        self.assertEqual(items["Upgrade"]["menus"], ["Workbench"])
        self.assertEqual(items["CutUpgrade"]["menus"], [])

    def test_no_trees_omits_menus_field(self):
        items = run(CATEGORIES)
        self.assertNotIn("menus", items["Upgrade"])


if __name__ == "__main__":
    unittest.main()
