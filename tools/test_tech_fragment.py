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
