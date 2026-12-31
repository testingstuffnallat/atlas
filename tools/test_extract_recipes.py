import json
import tempfile
import unittest
from pathlib import Path

from extract_recipes import extract


def run(craft_data, craft_tree=None):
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
        if craft_tree is not None:
            (root / "CraftTree.cs").write_text(craft_tree)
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

    def test_instantiated_schemes_are_the_menus(self):
        # The real shape: schemes in CraftTree, only the ones
        # Initialize instantiates are openable menus. A scheme
        # nothing instantiates is dead code and must not rescue
        # its items; category alone does not either.
        items = run(CATEGORIES, craft_tree="""
public class CraftTree {
    private static CraftNode WorkbenchScheme() {
        return new CraftNode("Root").AddNode(
            new CraftNode("Upgrade", TreeAction.Craft, TechType.Upgrade),
            new CraftNode("Group", TreeAction.Expand));
    }
    private static CraftNode DeadScheme() {
        return new CraftNode("Root").AddNode(
            new CraftNode("CutUpgrade", TreeAction.Craft, TechType.CutUpgrade));
    }
    public static void Initialize() {
        workbench = new CraftTree("Workbench", WorkbenchScheme());
    }
}
""")
        self.assertEqual(items["Upgrade"]["menus"], ["Workbench"])
        self.assertEqual(items["CutUpgrade"]["menus"], [])
        self.assertEqual(items["Other"]["menus"], [])

    def test_instantiated_scheme_records_nested_menu_paths(self):
        items = run(CATEGORIES, craft_tree="""
public class CraftTree {
    private static CraftNode FabricatorScheme() {
        return new CraftNode("Root").AddNode(
            new CraftNode("Food", TreeAction.Expand).AddNode(
                new CraftNode("CookedFood", TreeAction.Expand).AddNode(
                    new CraftNode("Upgrade", TreeAction.Craft, TechType.Upgrade))),
            new CraftNode("Water", TreeAction.Expand).AddNode(
                new CraftNode("Other", TreeAction.Craft, TechType.Other)));
    }
    private static CraftNode DeadScheme() {
        return new CraftNode("Root").AddNode(
            new CraftNode("CutUpgrade", TreeAction.Craft, TechType.CutUpgrade));
    }
    public static void Initialize() {
        fabricator = new CraftTree("Fabricator", FabricatorScheme());
    }
}
""")
        self.assertEqual(
            items["Upgrade"]["menu_paths"],
            [["Fabricator", "Food", "Cooked Food"]],
        )
        self.assertEqual(items["Other"]["menu_paths"], [["Fabricator", "Water"]])
        self.assertEqual(items["CutUpgrade"]["menu_paths"], [])

    def test_delegated_and_parameterised_schemes(self):
        # Below Zero shapes: the Seatruck fabricator delegates to
        # the Fabricator scheme under the same tree id, and the
        # Precursor part fabricators pass the crafted TechType as
        # the scheme argument.
        items = run(CATEGORIES, craft_tree="""
public class CraftTree {
    private static CraftNode FabricatorScheme() {
        return new CraftNode("Root").AddNode(
            new CraftNode("Upgrade", TreeAction.Craft, TechType.Upgrade));
    }
    private static CraftNode SeaTruckFabricatorScheme() {
        return FabricatorScheme();
    }
    private static CraftNode PrecursorPart(TechType techType) {
        return new CraftNode("Root").AddNode(
            new CraftNode(techType.AsString(), TreeAction.Craft, techType));
    }
    public static void Initialize() {
        fabricator = new CraftTree("Fabricator", FabricatorScheme());
        seatruckFabricator = new CraftTree("Fabricator", SeaTruckFabricatorScheme());
        precursorPart1 = new CraftTree("Precursor", PrecursorPart(TechType.Other));
    }
}
""")
        self.assertEqual(
            items["Upgrade"]["menus"], ["Fabricator", "SeatruckFabricator"]
        )
        self.assertEqual(
            items["Upgrade"]["menu_paths"],
            [["Fabricator"], ["Seatruck Fabricator"]],
        )
        self.assertEqual(items["Other"]["menus"], ["Precursor"])
        self.assertEqual(items["Other"]["menu_paths"], [["Precursor"]])

    def test_no_trees_omits_menus_field(self):
        items = run(CATEGORIES)
        self.assertNotIn("menus", items["Upgrade"])


if __name__ == "__main__":
    unittest.main()


class UnknownTechTypeTests(unittest.TestCase):
    def test_unknown_tech_types_flag_recipe_not_import(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "tech.json").write_text(json.dumps({"entries": [
                {"techType": 1, "ingredients": [{"techType": 2, "amount": 1}],
                 "linkedItems": [0, 99, 2]},
                {"techType": 3, "ingredients": [{"techType": 99, "amount": 1}]},
                {"techType": 99, "ingredients": [{"techType": 2, "amount": 1}]},
            ]}))
            (root / "enum.cs").write_text(
                "enum TechType {\n None = 0,\n Upgrade = 1,\n Part = 2,\n CutUpgrade = 3\n}"
            )
            (root / "craft.cs").write_text(CATEGORIES)
            (root / "lang.json").write_text("{}")
            items = {
                item["tech_type"]: item
                for item in extract(
                    root / "tech.json", root / "enum.cs",
                    root / "craft.cs", root / "lang.json",
                )
            }
            self.assertEqual(items["Upgrade"]["linked_item_ids"], ["part"])
            # Kept and flagged, not dropped: absence would read as
            # "no recipe exists".
            self.assertEqual(
                items["CutUpgrade"]["recipe_issue"], "unknown-ingredient"
            )
            self.assertEqual(items["CutUpgrade"]["ingredients"], [])


class CyclicRecipeTests(unittest.TestCase):
    def test_cycle_dependents_flagged_but_shared_ingredients_stay(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            # CutUpgrade -> Other -> CutUpgrade is a cycle, and
            # Upgrade depends on it; Part is only a shared raw
            # ingredient of the cycle members.
            (root / "tech.json").write_text(json.dumps({"entries": [
                {"techType": 1, "ingredients": [{"techType": 3, "amount": 1}]},
                {"techType": 3, "ingredients": [{"techType": 4, "amount": 1},
                                                {"techType": 2, "amount": 1}]},
                {"techType": 4, "ingredients": [{"techType": 3, "amount": 1}]},
            ]}))
            (root / "enum.cs").write_text(
                "enum TechType {\n None = 0,\n Upgrade = 1,\n Part = 2,\n"
                " CutUpgrade = 3,\n Other = 4\n}"
            )
            (root / "craft.cs").write_text(CATEGORIES)
            (root / "lang.json").write_text("{}")
            items = extract(
                root / "tech.json", root / "enum.cs",
                root / "craft.cs", root / "lang.json",
            )
            by_tech = {item["tech_type"]: item for item in items}
            for tech in ("Upgrade", "CutUpgrade", "Other"):
                self.assertEqual(by_tech[tech]["recipe_issue"], "cyclic")
            self.assertNotIn("recipe_issue", by_tech["Part"])
