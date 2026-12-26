from test_support import data_file, evidence_file
from pathlib import Path
import unittest, json, struct, hashlib
from extract_object_capabilities import classify, ent_tech_map

BASE = Path(__file__).resolve().parents[1]


class CapabilityTests(unittest.TestCase):
    def test_absent_coverage_is_unknown_and_disabled_pickup_is_not_available(self):
        entity = dict(
            id="x",
            name="Rock",
            prefab="WorldEntities/Doodads/Terrain/Rock.prefab",
            tech="",
        )
        hierarchy = {
            "Pickupable": ["Pickupable"],
            "IHandTarget": ["Pickupable", "Door"],
        }
        flags, known, _ = classify(entity, None, hierarchy, set())
        self.assertIsNone(flags["Pickupable"])
        self.assertIsNone(flags["Interactive"])
        self.assertFalse(known)
        root = "PPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 1\n"
        components = [
            ("PrefabIdentifier", root + '\tstring classId = "x"\n', None),
            (
                "Pickupable",
                root + "\tUInt8 m_Enabled = 1\n\tbool isPickupable = False\n",
                None,
            ),
            ("TechTag", root + "\tUInt8 m_Enabled = 1\n\tSInt32 type = 7\n", None),
        ]
        flags, known, _ = classify(
            entity, components, hierarchy, {"RockScan"}, {7: "RockScan"}
        )
        self.assertTrue(known)
        self.assertFalse(flags["Pickupable"])
        self.assertTrue(flags["Item"])
        self.assertTrue(flags["Interactive"])
        self.assertTrue(flags["Scannable"])
        components[1] = (
            "Pickupable",
            root + "\tUInt8 m_Enabled = 0\n\tbool isPickupable = True\n",
            None,
        )
        flags, _, _ = classify(entity, components, hierarchy, set())
        self.assertFalse(flags["Pickupable"])
        self.assertFalse(flags["Item"])

    def test_technical_segments_and_disabled_techtag_identity(self):
        hierarchy = {"Pickupable": ["Pickupable"], "IHandTarget": ["Pickupable"]}
        for prefab in [
            "WorldEntities/VFX/xLavaJetSmokeSmall.prefab",
            "WorldEntities/Lights/SafeShallows/Bounce.prefab",
            "WorldEntities/Atmosphere/GrassyPlateaus/Normal.prefab",
            "WorldEntities/Spawns/Spawn_Skyray_NoRoost.prefab",
        ]:
            flags, _, _ = classify(
                dict(id="x", name="x", prefab=prefab, tech=""),
                None,
                hierarchy,
                set(),
            )
            self.assertTrue(flags["Technical"], prefab)
            self.assertFalse(flags["Scenery"], prefab)
        # GetTechType reads a disabled root TechTag; a None tag is
        # unknown, not a definite not-scannable.
        root = "PPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 1\n"
        entity = dict(
            id="x",
            name="Rock",
            prefab="WorldEntities/Doodads/Terrain/Rock.prefab",
            tech="",
        )
        components = [
            ("PrefabIdentifier", root + '\tstring classId = "x"\n', None),
            ("TechTag", root + "\tUInt8 m_Enabled = 0\n\tSInt32 type = 7\n", None),
        ]
        flags, _, _ = classify(entity, components, hierarchy, {"RockScan"}, {7: "RockScan"})
        self.assertTrue(flags["Scannable"])
        components[1] = (
            "TechTag",
            root + "\tUInt8 m_Enabled = 1\n\tSInt32 type = 0\n",
            None,
        )
        flags, _, _ = classify(entity, components, hierarchy, {"RockScan"}, {0: "None"})
        self.assertIsNone(flags["Scannable"])

    def test_ent_tech_map_and_scannable_fallback(self):
        text = (
            'string prefabName = "Rock"\n\tSInt32 techType = 7\n'
            'string prefabName = "Rock"\n\tSInt32 techType = 8\n'
            'string prefabName = "NoneThing"\n\tSInt32 techType = 0\n'
        )
        # Exact stems, later entry wins, None is no identity.
        self.assertEqual(
            ent_tech_map(text, {0: "None", 7: "RockScan", 8: "OtherScan"}),
            {"Rock": "OtherScan"},
        )
        flags, _, _ = classify(
            dict(
                id="x",
                name="Rock",
                prefab="WorldEntities/Doodads/Terrain/Rock.prefab",
                tech="",
            ),
            None,
            {"Pickupable": [], "IHandTarget": []},
            {"OtherScan"},
            {},
            "OtherScan",
        )
        self.assertTrue(flags["Scannable"])

    def test_catalog_capabilities_and_orange_tablet_match_world_placement(self):
        meta = json.loads((data_file("metadata.json")).read_text())
        flags = json.loads((data_file("object-capabilities.json")).read_text())
        self.assertEqual(set(flags), {e["id"] for e in meta["types"]})
        tablet = next(
            (i, e)
            for i, e in enumerate(meta["types"])
            if e["id"] == "58247109-68b9-411f-b90f-63461df9753a"
        )
        self.assertEqual(tablet[1]["name"], "Orange tablet")
        self.assertEqual(tablet[1]["tech"], "PrecursorKey_Orange")
        self.assertIs(flags[tablet[1]["id"]]["Pickupable"], True)
        positions = [
            row[:3]
            for row in struct.iter_unpack(
                "<fffII", (data_file("objects.bin")).read_bytes()
            )
            if row[3] == tablet[0]
        ]
        self.assertEqual(len(positions), 1)
        for actual, expected in zip(positions[0], [-638.97966, -506.03339, -941.36523]):
            self.assertAlmostEqual(actual, expected, places=3)
        self.assertEqual(sum(e["PDA"] for e in flags.values()), 54)
        self.assertGreaterEqual(sum(e["DataBox"] for e in flags.values()), 20)


if __name__ == "__main__":
    unittest.main()
