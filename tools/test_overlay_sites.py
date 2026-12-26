from test_support import data_file
from pathlib import Path
import json, math, unittest
from extract_overlay_sites import kind, load_dump, local_point

BASE = Path(__file__).resolve().parents[1]


class OverlaySiteTests(unittest.TestCase):
    def test_records_and_no_lighting_pins(self):
        sites = json.loads((data_file("overlay-sites.json")).read_text())["sites"]
        self.assertEqual(len({s["id"] for s in sites}), len(sites))
        for s in sites:
            self.assertTrue(
                all(math.isfinite(v) and abs(v) < 4096 for v in s["position_xyz"])
            )
            self.assertNotIn("/Lights/", s["prefab"])
            self.assertNotIn("/Atmosphere/", s["prefab"])
        self.assertGreater(sum(s["kind"] == "DataBox" for s in sites), 30)
        self.assertGreater(sum(s["kind"] == "PDA" for s in sites), 30)

    def test_databoxes_have_recorded_blueprints(self):
        sites = json.loads((data_file("overlay-sites.json")).read_text())["sites"]
        boxes = [s for s in sites if s["kind"] == "DataBox"]
        self.assertTrue(
            any(s["properties"].get("TechType") == "PlasteelTank" for s in boxes)
        )
        self.assertTrue(
            any("Only while" in s["properties"].get("Spawn rule", "") for s in boxes)
        )

    def test_relative_transform_excludes_prefab_root(self):
        def t(pos, parent):
            return {
                "m_LocalPosition": dict(zip("XYZ", pos)),
                "m_LocalRotation": dict(zip("XYZW", [0, 0, 0, 1])),
                "m_LocalScale": dict(zip("XYZ", [2, 2, 2])),
                "m_Father": {"m_FileID": 0, "m_PathID": parent},
            }

        transforms = {1: t([100, 0, 0], 0), 2: t([3, 0, 0], 1), 3: t([1, 0, 0], 2)}
        self.assertEqual(local_point(transforms, 3, 1), [5, 0, 0])

    def test_real_vent_types_only(self):
        self.assertEqual(kind("WorldEntities/Environment/Geyser.prefab"), "Geyser")
        self.assertIsNone(kind("WorldEntities/Lights/Geyser_Light.prefab"))
        self.assertIsNone(kind("WorldEntities/Atmosphere/Geyser.prefab"))


    def test_type_filtered_dump_loads_identically(self):
        # prepare_overlay_sites now dumps transform,monoBehaviour
        # only; load_dump must see exactly the same records as from
        # an all-types dump of the same prefab.
        import tempfile

        def write(folder, extra):
            folder.mkdir(parents=True)
            rows = [
                ("Transform", "1"),
                ("MonoBehaviour", "2"),
            ] + extra
            (folder / "assets.xml").write_text(
                "<Assets>"
                + "".join(
                    "<Asset><Name>X</Name><Type>%s</Type><PathID>%s</PathID>"
                    "<Source>CAB-x</Source></Asset>" % row
                    for row in rows
                )
                + "</Assets>"
            )
            (folder / "1.txt").write_text(
                json.dumps(
                    {
                        "m_PathID": 1,
                        "m_GameObject": {"m_FileID": 0, "m_PathID": 9},
                        "m_Father": {"m_FileID": 0, "m_PathID": 0},
                        "m_LocalPosition": {"x": 0, "y": 0, "z": 0},
                        "m_LocalRotation": {"x": 0, "y": 0, "z": 0, "w": 1},
                        "m_LocalScale": {"x": 1, "y": 1, "z": 1},
                    }
                )
            )
            (folder / "2.txt").write_text("MonoBehaviour dump")
            for _, path_id in extra:
                (folder / (path_id + ".txt")).write_text("{}")

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            write(root / "filtered", [])
            write(
                root / "all",
                [("GameObject", "3"), ("MeshFilter", "4"), ("Material", "5")],
            )
            filtered = load_dump(root / "filtered")
            full = load_dump(root / "all")
            self.assertEqual(filtered[0], full[0])
            self.assertEqual(
                [(name, text) for name, text, _ in filtered[1]],
                [(name, text) for name, text, _ in full[1]],
            )


if __name__ == "__main__":
    unittest.main()
