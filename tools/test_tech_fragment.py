import unittest

from tech_fragment import parse_tech_fragment

DUMP = """
MonoBehaviour Base
\tList`1 techList
\t\t[0]
\t\t\tSInt32 techType = 10
\t\t\t\tfloat chance = 0.25
\t\t[1]
\t\t\tSInt32 techType = 0
\t\t\t\tfloat chance = 0.5
\tSInt32 defaultTechType = 12
"""


class TechFragmentTests(unittest.TestCase):
    def test_ordered_rolls_and_default(self):
        parsed = parse_tech_fragment(DUMP)
        self.assertEqual(parsed["rolls"], [(10, 0.25), (0, 0.5)])
        self.assertEqual(parsed["default"], 12)

    def test_json_and_unknown_default(self):
        parsed = parse_tech_fragment(
            '{"techList": [{"techType": 10, "chance": 2}],'
            ' "defaultTechType": 0}'
        )
        self.assertEqual(parsed["rolls"], [(10, 2.0)])
        self.assertEqual(parsed["default"], 0)

    def test_no_rolls_is_none(self):
        self.assertIsNone(parse_tech_fragment(""))
        self.assertIsNone(parse_tech_fragment('{"techList": []}'))


if __name__ == "__main__":
    unittest.main()


class StructuredRecordTests(unittest.TestCase):
    def test_unknown_outcomes_kept_explicit(self):
        from tech_fragment import structured_record

        parsed = parse_tech_fragment(DUMP)
        record = structured_record("host-1", parsed, {10: "Thing", 12: "Fallback"})
        self.assertEqual(
            record,
            {
                "host": "host-1",
                "rolls": [
                    {"tech": "Thing", "tech_id": 10, "chance": 0.25},
                    {"tech": None, "tech_id": 0, "chance": 0.5},
                ],
                "fallback": {"tech": "Fallback", "tech_id": 12},
            },
        )

    def test_unmapped_and_absent_fallback(self):
        from tech_fragment import structured_record

        record = structured_record(
            "host-2", {"rolls": [(99, 1.0)], "default": None}, {}
        )
        self.assertEqual(record["rolls"][0]["tech"], None)
        self.assertEqual(record["rolls"][0]["tech_id"], 99)
        self.assertIsNone(record["fallback"])

    def test_unparseable_roll_is_failure_not_dropped(self):
        # A techType without a parseable chance must fail the
        # component, not silently hand its mass to the fallback.
        self.assertIsNone(
            parse_tech_fragment(
                "List`1 techList\n\t\t[0]\n\t\t\tSInt32 techType = 10\n"
                "\tSInt32 defaultTechType = 12\n"
            )
        )
        self.assertIsNone(
            parse_tech_fragment(
                '{"techList": [{"techType": 10}], "defaultTechType": 12}'
            )
        )

    def test_empty_roll_list_with_fallback(self):
        parsed = parse_tech_fragment(
            '{"techList": [], "defaultTechType": 12}'
        )
        self.assertEqual(parsed, {"rolls": [], "default": 12})
