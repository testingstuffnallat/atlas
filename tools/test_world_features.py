"""Synthetic geometry checks for authored arch/brine extraction (no game assets required)."""

from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from extract_world_features import collider, box_corners, local_point, marker_valid, pointer, vector


class WorldFeatureTests(unittest.TestCase):
    def test_box_collider_layout_and_invalid_geometry(self):
        raw = struct.pack("<iqiq4B6f", 0, 125, 0, 0, 1, 1, 0, 0, 10, 20, 30, 1, 2, 3)
        self.assertEqual(len(raw), 52)
        self.assertEqual(
            collider(raw), (125, (10.0, 20.0, 30.0), (1.0, 2.0, 3.0), True, True)
        )
        self.assertEqual(box_corners([10, 20, 30], [1, 2, 3])[7], [6, 12, 18])
        with self.assertRaisesRegex(ValueError, "layout"):
            collider(raw[:-1])
        invalid = bytearray(raw)
        struct.pack_into("<f", invalid, 28, float("nan"))
        with self.assertRaisesRegex(ValueError, "geometry"):
            collider(invalid)

    def test_prefab_root_transform_is_replaced_not_double_applied(self):
        transform = lambda parent, pos, scale: dict(
            m_LocalPosition=dict(zip("XYZ", pos)),
            m_LocalScale=dict(zip("XYZ", scale)),
            m_LocalRotation=dict(zip("XYZW", [0, 0, 0, 1])),
            m_Father={"m_FileID": 0, "m_PathID": parent},
        )
        transforms = {
            1: transform(0, [1000, 2000, 3000], [9, 9, 9]),
            2: transform(1, [2, 3, 4], [2, 3, 4]),
        }
        self.assertEqual(local_point(transforms, 2, 1, [1, 1, 1]), [4, 6, 8])
        with self.assertRaisesRegex(ValueError, "chain"):
            local_point(transforms, 2, 99, [0, 0, 0])

    def test_pointer_source_scope_and_authored_destination(self):
        text = "PPtr<GameObject> m_GameObject\n int m_FileID = 0\n SInt64 m_PathID = 18\nVector3 warpToPos\n float x = 12.5\n float y = -1400\n float z = 300\n"
        self.assertEqual(pointer(text, "m_GameObject"), 18)
        self.assertEqual(vector(text, "warpToPos"), [12.5, -1400, 300])
        with self.assertRaisesRegex(ValueError, "External pointer"):
            pointer(text.replace("m_FileID = 0", "m_FileID = 1"), "m_GameObject")


if __name__ == "__main__":
    unittest.main()


class MarkerValidTests(unittest.TestCase):
    def make(self, root):
        import json
        folder = Path(root) / "stem"
        (folder / "raw").mkdir(parents=True)
        (folder / "assets.xml").write_text(
            "<Assets>"
            "<Asset><Name>t</Name><Type>Transform</Type>"
            "<PathID>1</PathID><Source>CAB-x</Source></Asset>"
            "<Asset><Name>m</Name><Type>MonoBehaviour</Type>"
            "<PathID>2</PathID><Source>CAB-x</Source></Asset>"
            "<Asset><Name>b</Name><Type>BoxCollider</Type>"
            "<PathID>3</PathID><Source>CAB-x</Source></Asset>"
            "</Assets>"
        )
        (folder / "1.txt").write_text("{}")
        (folder / "2.txt").write_text("MonoBehaviour Base\n")
        (folder / "raw" / "3.dat").write_bytes(b"raw")
        (folder / "complete.json").write_text(
            json.dumps({"dump_key": "key", "box_colliders": ["3"]})
        )
        return folder

    def test_valid_marker(self):
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            self.assertTrue(marker_valid(self.make(tmp), "key"))

    def test_legacy_and_stale_markers_rejected(self):
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            folder = self.make(tmp)
            self.assertFalse(marker_valid(folder, "other-key"))
            (folder / "complete.json").write_text("{}")
            self.assertFalse(marker_valid(folder, "key"))

    def test_missing_files_rejected(self):
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            folder = self.make(tmp)
            (folder / "raw" / "3.dat").unlink()
            self.assertFalse(marker_valid(folder, "key"))
        with tempfile.TemporaryDirectory() as tmp:
            folder = self.make(tmp)
            (folder / "2.txt").unlink()
            self.assertFalse(marker_valid(folder, "key"))
        with tempfile.TemporaryDirectory() as tmp:
            folder = self.make(tmp)
            (folder / "assets.xml").unlink()
            self.assertFalse(marker_valid(folder, "key"))
