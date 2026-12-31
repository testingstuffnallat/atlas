import os
import sys
import tempfile
import unittest
from pathlib import Path

# extract_world resolves the game layout at import time.
_tmp = tempfile.TemporaryDirectory()
_game = Path(_tmp.name)
(_game / "StreamingAssets/SNUnmanagedData/Build18").mkdir(parents=True)
(_game / "StreamingAssets/SNUnmanagedData/Build18/biomeMap.bin").write_bytes(b"\0\0")
os.environ.setdefault("ATLAS_GAME_ROOT", str(_game))
os.environ.setdefault("ATLAS_BUNDLE_DIR", str(_game))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import extract_cave_batches as cave


def root(batch, biome, atmosphere="cid-a"):
    return dict(batch=batch, biome=biome, atmosphere=atmosphere, prefab="")


class CaveBatchTests(unittest.TestCase):
    def test_atmosphere_prefab_biome_wins_over_serialized(self):
        results, stats = cave.resolve_batches(
            [root([0, 0, 0], "serialized")],
            {"cid-a": {"prefab_biome"}},
            lambda biome, prefab: ("layer:" + biome, "override-biome"),
        )
        self.assertEqual(results[0]["biome"], "prefab_biome")
        self.assertEqual(results[0]["layer"], "layer:prefab_biome")
        self.assertEqual(results[0]["layer_source"], "override-biome")
        self.assertEqual(stats["atmosphere_resolved"], 1)

    def test_conflicting_atmosphere_values_keep_serialized(self):
        results, stats = cave.resolve_batches(
            [root([0, 0, 0], "serialized")],
            {"cid-a": {"one", "two"}},
            lambda biome, prefab: (None, None),
        )
        self.assertEqual(results[0]["biome"], "serialized")
        self.assertEqual(stats["atmosphere_conflicts"], 1)

    def test_duplicates_dedup_and_conflicts_fail(self):
        results, stats = cave.resolve_batches(
            [root([0, 0, 0], "a"), root([0, 0, 0], "a")], {}, lambda biome, prefab: (None, None)
        )
        self.assertEqual(len(results), 1)
        self.assertEqual(stats["duplicate_batches"], 1)
        with self.assertRaises(ValueError):
            cave.resolve_batches(
                [root([0, 0, 0], "a"), root([0, 0, 0], "b")],
                {},
                lambda biome, prefab: (None, None),
            )

    def test_atmosphere_overrides_read_field_11(self):
        trees = [{
            "o1": {"cid": "cid-a", "components": {"AtmosphereVolume": {11: [b"kelpForest_Cave"]}}},
            "o2": {"cid": "cid-b", "components": {"AtmosphereVolume": {11: [b""]}}},
        }]
        self.assertEqual(
            cave.atmosphere_overrides(trees), {"cid-a": {"kelpForest_Cave"}}
        )


    def test_cells_cache_container_yields_embedded_trees(self):
        # CellsCache is a versioned container; feeding the whole file
        # to decode_tree fails its header check (the Caves import
        # failure). cache_tree_bytes must unwrap embedded payloads.
        def varint(n):
            out = b""
            while True:
                c = n & 0x7F
                n >>= 7
                out += bytes([c | (0x80 if n else 0)])
                if not n:
                    return out
        def field(num, value):
            return varint((num << 3) | 0) + varint(value)
        def message(payload):
            return varint(len(payload)) + payload
        tree = b"tree-payload"
        cell = field(3, len(tree)) + field(4, 0) + field(5, 0)
        container = message(field(1, 10) + field(2, 1)) + message(cell) + tree
        payloads, stats = cave.e.cache_tree_bytes("CellsCache", container)
        self.assertEqual(payloads, [tree])
        self.assertEqual(stats, {})
        payloads, _ = cave.e.cache_tree_bytes("BatchObjectsCache", tree)
        self.assertEqual(payloads, [tree])


if __name__ == "__main__":
    unittest.main()
