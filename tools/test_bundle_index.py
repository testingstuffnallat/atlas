"""Synthetic UnityFS headers; no copied game bundles."""

import struct
import tempfile
import unittest
from pathlib import Path

from bundle_index import bundle_index, bundle_members


def bundle_bytes(members):
    directory = b"\0" * 16
    directory += struct.pack(">I", 0)  # no storage blocks
    directory += struct.pack(">I", len(members))
    for member in members:
        directory += b"\0" * 20 + member.encode() + b"\0"
    header = b"UnityFS\0"
    header += struct.pack(">I", 6)
    header += b"5.x.x\0" + b"2021.3.0f1\0"
    header += struct.pack(">Q", 0)
    header += struct.pack(">III", len(directory), len(directory), 0)
    return header + directory


class BundleIndexTests(unittest.TestCase):
    def test_members_and_ambiguous_index_entries(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "a.bundle").write_bytes(bundle_bytes(["CAB-a", "CAB-shared"]))
            (root / "b.bundle").write_bytes(bundle_bytes(["CAB-b", "CAB-shared"]))
            (root / "notes.txt").write_text("not a bundle")
            self.assertEqual(bundle_members(root / "a.bundle"), ["CAB-a", "CAB-shared"])
            index = bundle_index(root)
        # A member in two bundles is ambiguous and resolves to neither.
        self.assertEqual(
            index, {"CAB-a": root / "a.bundle", "CAB-b": root / "b.bundle"}
        )


if __name__ == "__main__":
    unittest.main()
