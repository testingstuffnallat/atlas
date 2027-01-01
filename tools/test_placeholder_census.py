import tempfile
import unittest
from pathlib import Path

from placeholder_census import census, classify, scan_dump


def write_dump(folder, components):
    folder.mkdir(parents=True)
    entries = []
    for index, (name, target) in enumerate(components):
        path_id = 100 + index
        entries.append(
            "<Asset><Name>{}</Name><Type>MonoBehaviour</Type>"
            "<PathID>{}</PathID><Source>root.bundle</Source></Asset>".format(
                name, path_id
            )
        )
        text = (
            "PPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n"
            f"\t\tSInt64 m_PathID = {index + 1}\n"
        )
        if target:
            text += f'string prefabClassId = "{target}"\n'
        (folder / f"{path_id}.txt").write_text(text)
    (folder / "assets.xml").write_text(
        "<Assets>" + "".join(entries) + "</Assets>"
    )


class PlaceholderCensusTests(unittest.TestCase):
    def test_classify(self):
        self.assertEqual(
            classify("EntitySlotsPlaceholder", None, None), "handled"
        )
        self.assertEqual(
            classify("PlantPlaceholder", "x", "WorldEntities/Flora/x.prefab"),
            "reported",
        )
        self.assertEqual(
            classify(
                "PrefabPlaceholder",
                "x",
                "WorldEntities/Alterra/DataBoxes/x.prefab",
            ),
            "handled",
        )
        self.assertEqual(
            classify(
                "PrefabPlaceholder",
                "38ebd2e5-9dcc-4d7a-ada4-86a22e01191a",
                "WorldEntities/Precursor/ion.prefab",
            ),
            "handled",
        )
        self.assertEqual(
            classify(
                "PrefabPlaceholder",
                "y",
                "WorldEntities/Tools/knife.prefab",
            ),
            "candidate",
        )
        self.assertEqual(
            classify("PrefabPlaceholder", "missing", None), "reported"
        )

    def test_census_scans_all_placed_types(self):
        with tempfile.TemporaryDirectory() as temp:
            work = Path(temp) / "work"
            write_dump(
                work / "capability-prefabs/root_a",
                [
                    ("PrefabPlaceholder", "child-1"),
                    ("PlantPlaceholder", None),
                    ("TechTag", None),
                ],
            )
            meta = {
                "types": [
                    {
                        "id": "root-a",
                        "name": "Root A",
                        "prefab": "WorldEntities/Environment/root_a.prefab",
                        "tech": "",
                    },
                    {
                        "id": "root-b",
                        "name": "Root B",
                        "prefab": "WorldEntities/Environment/root_b.prefab",
                        "tech": "",
                    },
                ]
            }
            prefabs = {"child-1": "WorldEntities/Tools/knife.prefab"}
            report = census(meta, prefabs, work_root=work)
            self.assertEqual(report["placed_types"], 2)
            self.assertEqual(report["scanned_types"], 1)
            self.assertEqual(
                report["unscanned_types"],
                ["WorldEntities/Environment/root_b.prefab"],
            )
            self.assertEqual(report["counts"], {"candidate": 1, "reported": 1})
            self.assertEqual(
                report["by_component"],
                {"PrefabPlaceholder": 1, "PlantPlaceholder": 1},
            )
            self.assertEqual(len(report["candidates"]), 1)
            self.assertEqual(report["candidates"][0]["target"], "child-1")

    def test_listing_only_dump_does_not_shadow_complete(self):
        with tempfile.TemporaryDirectory() as temp:
            work = Path(temp) / "work"
            listing = work / "capability-prefabs/root_a"
            listing.mkdir(parents=True)
            (listing / "assets.xml").write_text(
                "<Assets><Asset><Name>PrefabPlaceholder</Name>"
                "<Type>MonoBehaviour</Type><PathID>100</PathID>"
                "<Source>root.bundle</Source></Asset></Assets>"
            )
            write_dump(
                work / "poi-prefabs/root_a",
                [("PrefabPlaceholder", "child-1")],
            )
            meta = {"types": [{
                "id": "root-a", "name": "Root A",
                "prefab": "WorldEntities/Environment/root_a.prefab",
                "tech": "",
            }]}
            prefabs = {"child-1": "WorldEntities/Tools/knife.prefab"}
            report = census(meta, prefabs, work_root=work)
            self.assertEqual(report["scanned_types"], 1)
            self.assertEqual(report["counts"], {"candidate": 1})

    def test_listing_only_alone_is_unscanned(self):
        with tempfile.TemporaryDirectory() as temp:
            work = Path(temp) / "work"
            listing = work / "capability-prefabs/root_a"
            listing.mkdir(parents=True)
            (listing / "assets.xml").write_text(
                "<Assets><Asset><Name>PrefabPlaceholder</Name>"
                "<Type>MonoBehaviour</Type><PathID>100</PathID>"
                "<Source>root.bundle</Source></Asset></Assets>"
            )
            meta = {"types": [{
                "id": "root-a", "name": "Root A",
                "prefab": "WorldEntities/Environment/root_a.prefab",
                "tech": "",
            }]}
            report = census(meta, {}, work_root=work)
            self.assertEqual(report["scanned_types"], 0)

    def test_scan_dump_missing(self):
        with tempfile.TemporaryDirectory() as temp:
            self.assertEqual(scan_dump(Path(temp) / "nope"), [])


if __name__ == "__main__":
    unittest.main()
