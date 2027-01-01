import unittest

from breakable_resource import (
    breakable_signature,
    breakable_yield_ids,
    parse_breakable_resource,
)

# Serialized shape mirrors AssetStudio MonoBehaviour dumps: prefabList
# entries carry prefabTechType/chance pairs, then the default fields.
SHALE_LIKE = """
MonoBehaviour Base
\tList`1 prefabList
\t\t[0]
\t\t\tAssetReferenceGameObject prefabReference
\t\t\tSInt32 prefabTechType = 10
\t\t\t\tfloat chance = 0.25
\t\t[1]
\t\t\tAssetReferenceGameObject prefabReference
\t\t\tSInt32 prefabTechType = 11
\t\t\t\tfloat chance = 0.5
\tAssetReferenceGameObject defaultPrefabReference
\tSInt32 defaultPrefabTechType = 12
\tfloat verticalSpawnOffset = 0.2
\tSInt32 numChances = 1
\tSInt32 hitsToBreak = 3
"""


class BreakableResourceTests(unittest.TestCase):
    def test_all_list_entries_and_default_are_yields(self):
        parsed = parse_breakable_resource(SHALE_LIKE)
        self.assertEqual(parsed["drops"], [(10, 0.25), (11, 0.5)])
        self.assertEqual(parsed["default"], 12)
        self.assertEqual(parsed["num_chances"], 1)
        self.assertEqual(parsed["hits_to_break"], 3)
        # Middle list entry (11) must not be flattened away.
        self.assertEqual(breakable_yield_ids(parsed), [10, 11, 12])

    def test_default_duplicating_list_entry_dedupes(self):
        parsed = parse_breakable_resource(
            SHALE_LIKE.replace("defaultPrefabTechType = 12", "defaultPrefabTechType = 11")
        )
        self.assertEqual(breakable_yield_ids(parsed), [10, 11])

    def test_json_dump(self):
        parsed = parse_breakable_resource(
            '{"prefabList": [{"prefabTechType": 10, "chance": 0.25},'
            ' {"prefabTechType": 11, "chance": 0.5}],'
            ' "defaultPrefabTechType": 12, "numChances": 2, "hitsToBreak": 3}'
        )
        self.assertEqual(breakable_yield_ids(parsed), [10, 11, 12])
        self.assertEqual(parsed["num_chances"], 2)

    def test_no_yields_is_none(self):
        self.assertIsNone(parse_breakable_resource(""))
        self.assertIsNone(parse_breakable_resource("MonoBehaviour Base\n"))
        self.assertIsNone(parse_breakable_resource('{"prefabList": []}'))
        self.assertEqual(breakable_yield_ids(None), [])
        self.assertIsNone(breakable_signature(None))

    def test_unknown_entries_keep_their_chance_mass(self):
        parsed = parse_breakable_resource(
            SHALE_LIKE.replace("prefabTechType = 11", "prefabTechType = 0")
            .replace("defaultPrefabTechType = 12", "defaultPrefabTechType = 0")
        )
        # The unknown entry and fallback stay explicit; known yield
        # ids exclude them without redistributing their mass.
        self.assertEqual(parsed["drops"], [(10, 0.25), (0, 0.5)])
        self.assertEqual(parsed["default"], 0)
        self.assertEqual(breakable_yield_ids(parsed), [10])
        parsed = parse_breakable_resource(
            '{"prefabList": [{"prefabTechType": 0, "chance": 1.5}],'
            ' "defaultPrefabTechType": 0}'
        )
        self.assertEqual(parsed["drops"], [(0, 1.5)])
        self.assertEqual(parsed["default"], 0)

    def test_non_mapping_argument_fails_loudly(self):
        # Passing a component list (the extract_tech_info bug) must
        # name the expected shape, not die on a string subscript.
        with self.assertRaisesRegex(TypeError, "parse_breakable_resource"):
            breakable_yield_ids([("BreakableResource", "100", "x", "y")])
        with self.assertRaisesRegex(TypeError, "parse_breakable_resource"):
            breakable_signature([("BreakableResource", "100", "x", "y")])

    def test_signature_distinguishes_middle_entries(self):
        other = parse_breakable_resource(
            SHALE_LIKE.replace("prefabTechType = 11", "prefabTechType = 13")
        )
        self.assertNotEqual(
            breakable_signature(parse_breakable_resource(SHALE_LIKE)),
            breakable_signature(other),
        )


if __name__ == "__main__":
    unittest.main()
