"""Normalisation rules for Inspect item/container sizes."""

import unittest

import tech_sizes


class TechSizeTests(unittest.TestCase):
    def test_item_size_per_axis_default(self):
        self.assertEqual(tech_sizes.item_size({}), [1, 1])
        self.assertEqual(tech_sizes.item_size({"itemSize": {"x": 2}}), [2, 1])
        self.assertEqual(tech_sizes.item_size({"itemSize": {"y": 3}}), [1, 3])
        self.assertEqual(
            tech_sizes.item_size({"itemSize": {"x": 2, "y": 2}}), [2, 2]
        )
        self.assertEqual(
            tech_sizes.item_size({"itemSize": {"x": 0, "y": -1}}), [1, 1]
        )
        self.assertEqual(tech_sizes.item_size({"itemSize": "2x2"}), [1, 1])

    def test_container_size_requires_positive_whole_cells(self):
        self.assertEqual(tech_sizes.container_size(6, 8), [6, 8])
        self.assertEqual(tech_sizes.container_size(4.0, 4.0), [4, 4])
        self.assertIsNone(tech_sizes.container_size(None, 4))
        self.assertIsNone(tech_sizes.container_size(0, 4))
        self.assertIsNone(tech_sizes.container_size(2.5, 4))
        self.assertIsNone(tech_sizes.container_size(True, 4))

    def test_enum_value_names_raw_and_none_default(self):
        names = tech_sizes.enum_names(
            "public enum EquipmentType\n{\n\tNone = 0,\n\tHand = 1,\n"
            "\tSeamothModule = 13\n}\n"
        )
        self.assertEqual(names[13], "SeamothModule")
        self.assertEqual(tech_sizes.enum_value(1, names), "Hand")
        self.assertEqual(tech_sizes.enum_value(99, names), 99)
        self.assertEqual(tech_sizes.enum_value(13, {}), 13)
        self.assertIsNone(tech_sizes.enum_value(0, names))
        self.assertIsNone(tech_sizes.enum_value(None, names))

    def test_merge_container_sizes(self):
        self.assertIsNone(tech_sizes.merge_container_sizes([]))
        self.assertEqual(
            tech_sizes.merge_container_sizes([[6, 8], [6, 8]]),
            ("container_size", [6, 8]),
        )
        self.assertEqual(
            tech_sizes.merge_container_sizes([[6, 8], [4, 4]]),
            ("container_sizes", [[4, 4], [6, 8]]),
        )


if __name__ == "__main__":
    unittest.main()
