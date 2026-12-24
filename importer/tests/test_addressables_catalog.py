"""Binary Below Zero catalogs must retain the same dependency semantics as JSON."""

import base64
import struct
import json
import os
import sys
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from addressables_catalog import catalog_path, decode, label_dependencies, load, load_game
from extract_crafting_icons import atlas_dependencies


def integer(value):
    return struct.pack("<i", value)


def string(value):
    data = value.encode()
    length, prefix = len(data), bytearray()
    while length >= 128:
        prefix.append((length & 127) | 128)
        length >>= 7
    return bytes(prefix) + bytes([length]) + data


def blob(value):
    return integer(len(value)) + value


class CatalogTests(unittest.TestCase):
    def binary(self):
        initialization = b"".join(
            string(s) for s in ("provider", "assembly", "class", "{}")
        )
        ids = [
            "Assets/Atlases/Items.spriteatlas",
            "{RuntimePath}/StandaloneOSX/icons.bundle",
        ]
        buckets = integer(1) + integer(0) + integer(1) + integer(1)
        entries = (
            integer(2)
            + struct.pack("<7i", 0, 0, 0, 0, -1, 0, 0)
            + struct.pack("<7i", 1, 0, -1, 0, -1, 0, 0)
        )
        return (
            string("AddressablesMainContentCatalog")
            + initialization * 2
            + integer(1)
            + initialization
            + integer(1)
            + string("provider")
            + integer(len(ids))
            + b"".join(map(string, ids))
            + blob(b"keys")
            + buckets
            + blob(entries)
            + blob(b"extra")
            + integer(1)
            + string("Unity")
            + string("SpriteAtlas")
        )

    def test_binary_dependencies_and_json_are_equivalent(self):
        import json

        binary = decode(self.binary())
        self.assertEqual(atlas_dependencies(binary), ["icons.bundle"])
        self.assertEqual(decode(json.dumps(binary).encode()), binary)
        self.assertEqual(base64.b64decode(binary["m_KeyDataString"]), b"keys")

    def test_authored_unicode_label_resolves_only_its_bundle_closure(self):
        label = "Terrain snow 雪"
        encoded = label.encode("utf-16-le")
        label_key = b"\x01" + integer(len(encoded)) + encoded
        other_key = b"\x00" + integer(6) + b"bundle"
        keys = integer(2) + label_key + other_key
        buckets = integer(2) + integer(4) + integer(1) + integer(0)
        buckets += integer(4 + len(label_key)) + integer(1) + integer(1)
        entries = (
            integer(2)
            + struct.pack("<7i", 0, 0, 1, 0, -1, 0, 0)
            + struct.pack("<7i", 1, 0, -1, 0, -1, 0, 0)
        )
        catalog = {
            "m_KeyDataString": base64.b64encode(keys).decode(),
            "m_BucketDataString": base64.b64encode(buckets).decode(),
            "m_EntryDataString": base64.b64encode(entries).decode(),
            "m_InternalIds": ["Assets/Terrain/Snow.prefab", "/data/snow.bundle"],
        }
        self.assertEqual(
            label_dependencies(catalog, label),
            (["Assets/Terrain/Snow.prefab"], ["snow.bundle"]),
        )
        with self.assertRaisesRegex(ValueError, "Missing authored"):
            label_dependencies(catalog, "different label")
        catalog["m_BucketDataString"] = base64.b64encode(buckets[:-1]).decode()
        with self.assertRaises(ValueError):
            label_dependencies(catalog, label)

    def test_binary_catalog_in_json_named_file_and_bin_fallback(self):
        with tempfile.TemporaryDirectory() as temp:
            game = Path(temp)
            folder = game / "StreamingAssets/aa"
            folder.mkdir(parents=True)
            (folder / "catalog.json").write_bytes(self.binary())
            self.assertEqual(catalog_path(game), folder / "catalog.json")
            self.assertEqual(atlas_dependencies(load_game(game)), ["icons.bundle"])
            (folder / "catalog.json").unlink()
            (folder / "catalog.bin").write_bytes(self.binary())
            self.assertEqual(catalog_path(game), folder / "catalog.bin")
            self.assertEqual(atlas_dependencies(load_game(game)), ["icons.bundle"])

    def test_truncation_trailing_bytes_and_negative_counts_rejected(self):
        data = self.binary()
        for damaged in (data[:-1], data + b"junk", data[:35], string("UnknownCatalog")):
            with self.assertRaises((ValueError, UnicodeError)):
                decode(damaged)
        prefix = string("AddressablesMainContentCatalog")
        initialization = b"".join(string("") for _ in range(4))
        with self.assertRaises(ValueError):
            decode(prefix + initialization * 2 + integer(-1))


class SharedParseCacheTests(unittest.TestCase):
    def test_load_shares_parse_and_invalidates_on_source_change(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "catalog.json"
            cache = root / "cache.json"
            doc = {"m_LocatorId": "x", "m_InternalIds": ["a.bundle"]}
            source.write_text(json.dumps(doc))
            with patch.dict(os.environ, {"ATLAS_CATALOG_CACHE": str(cache)}):
                self.assertEqual(load(source), doc)
                self.assertTrue(cache.is_file())
                # Second load is served from the shared cache even if
                # decoding would now fail on the same fingerprint.
                with patch(
                    "addressables_catalog.decode", side_effect=AssertionError
                ):
                    self.assertEqual(load(source), doc)
                doc["m_InternalIds"] = ["b.bundle", "c.bundle"]
                source.write_text(json.dumps(doc))
                self.assertEqual(load(source), doc)
                # Same size and mtime, different bytes: the content
                # hash must still invalidate the shared parse.
                stat = source.stat()
                doc["m_InternalIds"] = ["x.bundle", "y.bundle"]
                source.write_text(json.dumps(doc))
                os.utime(source, ns=(stat.st_atime_ns, stat.st_mtime_ns))
                self.assertEqual(load(source), doc)
                # A moved install with identical bytes still hits.
                moved = root / "elsewhere/catalog.json"
                moved.parent.mkdir()
                moved.write_bytes(source.read_bytes())
                with patch(
                    "addressables_catalog.decode", side_effect=AssertionError
                ):
                    self.assertEqual(load(moved), doc)
