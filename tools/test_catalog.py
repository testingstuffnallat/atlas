from test_support import data_file, evidence_file
from pathlib import Path
import unittest, json
from build_catalog import build, category

BASE = Path(__file__).resolve().parents[1]


class CatalogTests(unittest.TestCase):
    def test_all_objects_and_flora_exclusions(self):
        meta = json.loads((data_file("metadata.json")).read_text())
        c = json.loads((data_file("catalog.json")).read_text())
        self.assertEqual(set(c), {e["id"] for e in meta["types"]})
        for e in meta["types"]:
            p = e["prefab"].lower()
            k = c[e["id"]]["kind"]
            if "rudimentary" in e["name"].lower() and "tablet" in e["name"].lower():
                self.assertEqual(k, "Precursor")
            elif "tablet" in e["name"].lower() or e["tech"].lower().startswith(
                "precursorkey"
            ):
                self.assertEqual(k, "Tablets")
            elif "precursor" in (p + " " + e["name"].lower() + " " + e["tech"].lower()):
                self.assertEqual(k, "Precursor")
            elif "/eggs/" in p:
                self.assertEqual(k, "Eggs")
            if k == "Flora":
                self.assertFalse(
                    any(
                        x in p
                        for x in [
                            "/debris/",
                            "/wrecks/",
                            "entrance",
                            "stalactite",
                            "collision",
                            "submarine/build",
                        ]
                    )
                )

    def test_rudimentary_tablet_is_alien(self):
        self.assertEqual(
            category(
                dict(
                    name="Rudimentary Tablet",
                    tech="",
                    prefab="WorldEntities/Precursor/RudimentaryTablet.prefab",
                )
            ),
            "Precursor",
        )

    def test_numbered_variants_and_gameplay_differences(self):
        def e(id, name, tech=""):
            return dict(
                id=id,
                name=name,
                tech=tech,
                prefab="WorldEntities/Doodads/Land/" + name + ".prefab",
            )

        a, b = e("a", "Fern 01"), e("b", "Fern 02")
        entries, _ = build({"types": [a, b]}, {"by_entity": {}})
        self.assertEqual(entries["a"]["name"], entries["b"]["name"])
        entries, _ = build(
            {"types": [a, b]},
            {"by_entity": {"a": {"Health": "20"}, "b": {"Health": "40"}}},
        )
        self.assertNotEqual(entries["a"]["name"], entries["b"]["name"])
        b["tech"] = "DifferentPlant"
        entries, _ = build({"types": [a, b]}, {"by_entity": {}})
        self.assertNotEqual(entries["a"]["name"], entries["b"]["name"])

    def test_wrecks_pods_and_functional_objects_keep_numbers(self):
        for base in [
            "EscapePod",
            "ExplorableWreck",
            "Aurora LivingArea PDA",
            "Precursor Console",
        ]:
            rows = [
                dict(
                    id=str(i),
                    name=base + str(i),
                    tech="",
                    prefab="WorldEntities/Environment/" + base + str(i) + ".prefab",
                )
                for i in [1, 2]
            ]
            entries, _ = build({"types": rows}, {"by_entity": {}})
            self.assertNotEqual(entries["1"]["name"], entries["2"]["name"])

    def test_below_zero_wrecks_and_bases(self):
        cases = [
            ("WorldEntities/ShipWreck/ShipWreck1.prefab", "LargeWreck"),
            ("WorldEntities/ShipWreck/ShipWreck3.prefab", "LargeWreck"),
            ("WorldEntities/ShipWreck/crashed_ship_chunk_01.prefab", "Wreck"),
            ("WorldEntities/Alterra/AbandonedBases/AlterraBase1/Alterra_Base_1.prefab", "Base"),
            ("WorldEntities/Alterra/ResearchBase/Base_ResearchBase_03.prefab", "Base"),
        ]
        for prefab, expected in cases:
            self.assertEqual(
                category(dict(name="x", tech="", prefab=prefab)), expected, prefab
            )
        # Wreck props are not large wrecks.
        self.assertNotEqual(
            category(dict(name="x", tech="", prefab="WorldEntities/ShipWreck/ShipWreck_bed_wide.prefab")),
            "LargeWreck",
        )


if __name__ == "__main__":
    unittest.main()
