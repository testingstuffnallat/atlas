"""Guardrails for the prefab-data container-size merge.

These pin the failure that shipped zero container sizes: sizes
must come from serialized prefab documents, a storage component
without a usable size fails the section, and no sizes at all
fails it too. Seed identities and item sizes ride the same join.
"""

import unittest

import container_sizes


def _prefabs():
    return {
        "by_tech": {
            "Locker": {
                "scalars": {"StorageContainer": {"width": 6, "height": 8}},
                "documents": {
                    "StorageContainer": [
                        "StorageContainer\n  SInt32 width = 6\n"
                        "  SInt32 height = 8\n"
                    ],
                    "PrefabIdentifier": [
                        'PrefabIdentifier\n  String classId = "locker-class"\n'
                    ],
                },
            },
            "RocketBase": {
                "documents": {
                    "StorageContainer": [
                        "SInt32 width = 3\nSInt32 height = 6\n",
                        "SInt32 width = 4\nSInt32 height = 4\n",
                    ]
                }
            },
            "MelonSeed": {
                "scalars": {
                    "Plantable": {},
                    "PrefabIdentifier": {"classId": "melon-seed-class"},
                }
            },
        }
    }


class ContainerSizeMergeTests(unittest.TestCase):
    def test_sizes_merge_from_documents_and_seed_defaults(self):
        info = {"by_tech": {"Locker": {"item_size": [1, 1]}}}
        containers, seeds = container_sizes.merge_container_sizes_into(
            info, _prefabs()
        )
        self.assertEqual(containers, 2)
        self.assertEqual(seeds, 1)
        self.assertEqual(info["by_tech"]["Locker"]["container_size"], [6, 8])
        self.assertEqual(
            info["by_tech"]["RocketBase"]["container_sizes"],
            [[3, 6], [4, 4]],
        )
        self.assertEqual(info["by_tech"]["MelonSeed"]["item_size"], [1, 1])

    def test_zero_sizes_fail_loudly(self):
        with self.assertRaises(ValueError):
            container_sizes.merge_container_sizes_into(
                {"by_tech": {}}, {"by_tech": {}}
            )

    def test_storage_component_without_size_fails_loudly(self):
        prefabs = {
            "by_tech": {
                "Locker": {"documents": {"StorageContainer": ["no size"]}}
            }
        }
        with self.assertRaisesRegex(ValueError, "Locker"):
            container_sizes.merge_container_sizes_into(
                {"by_tech": {}}, prefabs
            )

    def test_identifiers_fill_only_missing_classes(self):
        identifiers = {"locker-class": {"tech_name": "Existing"}}
        added = container_sizes.merge_identifiers(identifiers, _prefabs())
        self.assertEqual(added, 1)
        self.assertEqual(identifiers["locker-class"]["tech_name"], "Existing")
        self.assertEqual(
            identifiers["melon-seed-class"]["tech_name"], "MelonSeed"
        )


if __name__ == "__main__":
    unittest.main()
