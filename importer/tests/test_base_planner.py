"""Authored tiny fixtures: planner imports never need a world cache or game assets."""

import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "importer"), str(ROOT / "tools")]
from extract_base_planner import catalog_order, enumeration, cell_dimensions


class PlannerOwnershipTests(unittest.TestCase):
    def test_base_planning_sections_are_split_and_exact(self):
        # Format v2 splits the old combined base-planner section into
        # catalogue, placement rules and models; the legacy key and
        # its aliases are gone.
        from lib.registry import Registry

        registry = Registry()
        files = {key: row["files"] for key, row in registry.sections.items()}
        self.assertEqual(files["builder-catalogue"], ["builder-catalogue.json"])
        self.assertEqual(files["placement-rules"], ["placement-rules.json"])
        self.assertEqual(files["builder-models"], ["base-planner-models"])
        for legacy in ("base-planner", "base planning", "planning"):
            self.assertNotIn(legacy, files)

        expanded = registry.expand_selection(
            {"checkboxes": ["base-planning"]}, "subnautica"
        )
        self.assertEqual(
            expanded["sections"],
            ["builder-catalogue", "placement-rules", "builder-models"],
        )
        self.assertEqual(expanded["artifacts"], [])
        nodes = registry.script_plan(expanded)
        catalogue = next(
            node for node in nodes if node.get("section") == "builder-catalogue"
        )
        self.assertIn(
            "tools/extract_base_planner.py", catalogue["fingerprint_files"]
        )
        self.assertIn(
            "tools/base_planner_rules.py", catalogue["fingerprint_files"]
        )
        # Physics, material and texture-binding code changes the
        # catalogue models too; they are named explicitly, not only
        # reached through the import closure.
        for name in (
            "tools/base_planner_physics.py",
            "tools/model_materials.py",
            "tools/extract_model_textures.py",
        ):
            self.assertIn(name, catalogue["fingerprint_files"])


class BuilderParserTests(unittest.TestCase):
    def test_author_order_not_alphabetical_and_blacklist(self):
        source = """TechGroup.BasePieces\nTechCategory.BasePiece\nTechType.Foundation\nTechType.Corridor\nTechGroup.Resources\nTechCategory.BasicMaterials\nTechType.Ore\nTechGroup.InteriorModules\nTechCategory.InteriorModule\nTechType.Radio\nTechType.OldRadio\nprivate static readonly HashSet<TechType> blacklist = new HashSet<TechType> { TechType.OldRadio };"""
        self.assertEqual(
            catalog_order(source),
            [
                ("Foundation", "BasePieces", "BasePiece"),
                ("Corridor", "BasePieces", "BasePiece"),
                ("Radio", "InteriorModules", "InteriorModule"),
            ],
        )

    def test_catalog_order_beyond_one_entry_per_line(self):
        source = """private static readonly HashSet<TechType> blacklist = new HashSet<TechType> { TechType.OldRadio };
TechGroup.BasePieces TechCategory.BasePiece TechType.Foundation TechType.Corridor
TechGroup.InteriorModules, TechCategory.InteriorModule, TechType.Radio, TechType.OldRadio, TechType.Planter"""
        self.assertEqual(
            catalog_order(source),
            [
                ("Foundation", "BasePieces", "BasePiece"),
                ("Corridor", "BasePieces", "BasePiece"),
                ("Radio", "InteriorModules", "InteriorModule"),
                ("Planter", "InteriorModules", "InteriorModule"),
            ],
        )

    def test_cell_dimensions_use_enum_indexes(self):
        source = """public enum CellType : byte { Empty, Room, Corridor = 2 } public static readonly Int3[] CellSize = new Int3[3] { Int3.zero, new Int3(3,1,3), new Int3(1) };"""
        self.assertEqual(enumeration(source, "CellType")["Corridor"], 2)
        self.assertEqual(
            cell_dimensions(source),
            {"Empty": [0, 0, 0], "Room": [3, 1, 3], "Corridor": [1, 1, 1]},
        )


if __name__ == "__main__":
    unittest.main()
