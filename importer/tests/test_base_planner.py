"""Authored tiny fixtures: planner imports never need a world cache or game assets."""

import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "importer"), str(ROOT / "tools")]
import data_sections
from manage_data import delete
from import_game import validate_base_planner
from extract_base_planner import catalog_order, enumeration, cell_dimensions


class PlannerOwnershipTests(unittest.TestCase):
    def test_independent_section_deletion_preserves_other_tabs(self):
        self.assertEqual(
            set(data_sections.files("base-planner", "subnautica")),
            {"base-planner.json", "base-planner-models"},
        )
        self.assertEqual(
            data_sections.selected("base planning", "subnautica"),
            data_sections.selected("base-planner", "subnautica"),
        )
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "data"
            root.mkdir()
            (root / "base-planner-models").mkdir()
            (root / "base-planner-models/room.bin").write_bytes(b"fixture")
            (root / "base-planner.json").write_text("{}")
            (root / "recipes.json").write_text("[]")
            (root / "manifest.json").write_text(json.dumps({"schema_version": 1}))
            delete(root, "base-planner")
            self.assertFalse((root / "base-planner-models").exists())
            self.assertFalse((root / "base-planner.json").exists())
            self.assertEqual((root / "recipes.json").read_text(), "[]")
            self.assertTrue((root / "manifest.json").exists())

    def test_validator_checks_body_and_individual_parts(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "base-planner-models").mkdir()
            # One authored triangle, three distinct vertices, no game fixture.
            raw = b"ATLAS3D1" + struct.pack("<II6f", 3, 3, 0, 0, 0, 1, 0, 1)
            for x, z in [(0, 0), (1, 0), (0, 1)]:
                raw += struct.pack("<6f", x, 0, z, 0, 1, 0)
            raw += struct.pack("<3I", 0, 1, 2)
            (root / "base-planner-models/room.bin").write_bytes(raw)
            doc = {
                "schema_version": 1,
                "rules": {
                    "schema_version": 1,
                    "integrity": {"cell": {"Room": -2}, "face": {"Window": -3}},
                    "energy": {"solar": {"rate": 6}},
                },
                "pieces": [
                    {
                        "mesh": "base-planner-models/room.bin",
                        "body_mesh": "base-planner-models/room.bin",
                        "mesh_parts": [{"mesh": "base-planner-models/missing.bin"}],
                    }
                ],
            }
            (root / "base-planner.json").write_text(json.dumps(doc))
            with self.assertRaisesRegex(ValueError, "Missing base-planner asset"):
                validate_base_planner(root)
            doc["pieces"][0]["mesh_parts"][0]["mesh"] = "../elsewhere.bin"
            (root / "base-planner.json").write_text(json.dumps(doc))
            with self.assertRaisesRegex(ValueError, "Invalid base-planner asset path"):
                validate_base_planner(root)
            doc["pieces"][0]["mesh_parts"][0]["mesh"] = "base-planner-models/room.bin"
            (root / "base-planner.json").write_text(json.dumps(doc))
            validate_base_planner(root)
            doc["pieces"][0]["mesh_parts"][0]["connection_mesh"] = (
                "base-planner-models/missing-connection.bin"
            )
            (root / "base-planner.json").write_text(json.dumps(doc))
            with self.assertRaisesRegex(ValueError, "Missing base-planner asset"):
                validate_base_planner(root)
            doc["pieces"][0]["mesh_parts"][0].pop("connection_mesh")
            doc["pieces"][0]["mesh_variants"] = {"Room": "../missing-hatch.bin"}
            (root / "base-planner.json").write_text(json.dumps(doc))
            with self.assertRaisesRegex(ValueError, "Invalid base-planner asset path"):
                validate_base_planner(root)

    def test_validator_rejects_empty_rules(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for rules in (None, {}, {"schema_version": 1, "integrity": {}, "energy": {}}):
                doc = {"schema_version": 1, "pieces": [{"tech": "Room"}]}
                if rules is not None:
                    doc["rules"] = rules
                (root / "base-planner.json").write_text(json.dumps(doc))
                with self.assertRaisesRegex(ValueError, "rules are empty"):
                    validate_base_planner(root)

    def test_texture_validation_confines_paths_and_matches_geometry(self):
        import hashlib
        from PIL import Image

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            folder = root / "base-planner-models"
            textures = folder / "textures"
            textures.mkdir(parents=True)
            raw = b"ATLAS3D1" + struct.pack("<II6f", 3, 3, 0, 0, 0, 1, 0, 1)
            for x, z in [(0, 0), (1, 0), (0, 1)]:
                raw += struct.pack("<6f", x, 0, z, 0, 1, 0)
            raw += struct.pack("<3I", 0, 1, 2)
            (folder / "room.bin").write_bytes(raw)
            (root / "base-planner.json").write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "rules": {
                            "schema_version": 1,
                            "integrity": {
                                "cell": {"Room": -2},
                                "face": {"Window": -3},
                            },
                            "energy": {"solar": {"rate": 6}},
                        },
                        "pieces": [{"mesh": "base-planner-models/room.bin"}],
                    }
                )
            )
            Image.new("RGBA", (2, 2), (0, 100, 200, 80)).save(textures / "glass.png")
            visual = {
                "mesh_sha256": hashlib.sha256(raw).hexdigest(),
                "uv": [[0, 0], [1, 0], [0, 1]],
                "materials": [
                    {"color": [1, 1, 1, 1], "alpha_mode": 2, "texture": "glass.png"}
                ],
                "batches": [{"start": 0, "count": 3, "material": 0}],
            }

            def save():
                (textures / "room.json").write_text(json.dumps(visual))

            save()
            validate_base_planner(root)
            visual["materials"][0]["cull_mode"] = 3
            save()
            with self.assertRaisesRegex(ValueError, "culling mode"):
                validate_base_planner(root)
            visual["materials"][0]["cull_mode"] = 2
            visual["uv"].pop()
            save()
            with self.assertRaisesRegex(ValueError, "UVs"):
                validate_base_planner(root)
            visual["uv"].append([0, 1])
            visual["materials"][0]["texture"] = "../glass.png"
            save()
            with self.assertRaisesRegex(ValueError, "texture path"):
                validate_base_planner(root)
            visual["materials"][0]["texture"] = "glass.png"
            save()
            (textures / "glass.png").write_bytes(b"not a PNG")
            with self.assertRaisesRegex(ValueError, "texture image"):
                validate_base_planner(root)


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
