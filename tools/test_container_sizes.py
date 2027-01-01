"""Guardrails for the prefab-data container-size merge.

These pin the failure that shipped zero container sizes: sizes
must come from serialized prefab documents, a storage component
without a usable size fails the section, and no sizes at all
fails it too. Seed identities and item sizes ride the same join.
"""

import tempfile
import unittest
from pathlib import Path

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

    def _stem_dump(self, folder, stem, sizes):
        dump = Path(folder) / stem
        dump.mkdir(parents=True)
        for index, (width, height) in enumerate(sizes):
            (dump / f"StorageContainer @{-100 - index}.txt").write_text(
                "MonoBehaviour Base\n"
                f"\tSInt32 width = {width}\n"
                f"\tSInt32 height = {height}\n",
                encoding="utf-8",
            )
        return dump

    def test_non_enttech_stem_sizes_merge_by_host_tech(self):
        # Guardrail: containment planter, scanner room, filtration,
        # Cyclops lockers and lifepod sizes come from their bundle
        # stems, not code hardcodes in Inspect.
        with tempfile.TemporaryDirectory() as folder:
            stems = [
                ("waterpark.prefab", "BaseWaterPark", [(4, 4)]),
                ("waterparklarge.prefab", "BaseWaterPark", [(4, 4), (4, 4)]),
                ("maproomfunctionality.prefab", "BaseMapRoom", [(2, 2)]),
                ("filtrationmachine.prefab", "BaseFiltrationMachine", [(2, 2)]),
                ("cyclops.unity", "CyclopsLocker", [(3, 6)] * 5),
                ("escapepod.unity", "EscapePod", [(4, 8)]),
            ]
            dumps = [
                (stem, tech, self._stem_dump(folder, stem, sizes))
                for stem, tech, sizes in stems
            ]
            info = {"by_tech": {}}
            containers, _seeds = container_sizes.merge_container_sizes_into(
                info, _prefabs(), dumps
            )
            self.assertEqual(containers, 7)
            expected = {
                "BaseWaterPark": [4, 4],
                "BaseMapRoom": [2, 2],
                "BaseFiltrationMachine": [2, 2],
                "CyclopsLocker": [3, 6],
                "EscapePod": [4, 8],
            }
            for tech, size in expected.items():
                self.assertEqual(info["by_tech"][tech]["container_size"], size)

    def test_missing_stem_dump_fails_loudly(self):
        with tempfile.TemporaryDirectory() as folder:
            empty = Path(folder) / "waterpark.prefab"
            empty.mkdir()
            for dumps in (
                [("waterpark.prefab", "BaseWaterPark", empty)],
                [("waterpark.prefab", "BaseWaterPark", Path(folder) / "absent")],
            ):
                with self.assertRaisesRegex(ValueError, "waterpark"):
                    container_sizes.merge_container_sizes_into(
                        {"by_tech": {}}, _prefabs(), dumps
                    )

    def test_disagreeing_stem_sizes_fail_loudly(self):
        with tempfile.TemporaryDirectory() as folder:
            dump = self._stem_dump(folder, "cyclops.unity", [(3, 6), (4, 4)])
            with self.assertRaisesRegex(ValueError, "CyclopsLocker"):
                container_sizes.merge_container_sizes_into(
                    {"by_tech": {}},
                    _prefabs(),
                    [("cyclops.unity", "CyclopsLocker", dump)],
                )

    def test_exosuit_serialized_size_is_never_published(self):
        # Guardrail: the Prawn prefab serializes 6x2 but the game
        # resizes it in code; neither prefab data nor an earlier
        # tech-info pass may publish that size.
        prefabs = _prefabs()
        prefabs["by_tech"]["Exosuit"] = {
            "documents": {
                "StorageContainer": ["SInt32 width = 6\nSInt32 height = 2\n"]
            }
        }
        info = {"by_tech": {"Exosuit": {"container_size": [6, 2]}}}
        container_sizes.merge_container_sizes_into(info, prefabs)
        self.assertNotIn("container_size", info["by_tech"]["Exosuit"])
        self.assertNotIn("container_sizes", info["by_tech"]["Exosuit"])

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
