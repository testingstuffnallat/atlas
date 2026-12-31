"""Synthetic world-decode checks (no game assets required)."""

import math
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
import extract_world as world


def obj(id, parent="", pos=(0, 0, 0), quat=(0, 0, 0, 1), scale=(1, 1, 1)):
    return dict(
        id=id, cid="cid-" + id, parent=parent, trs=(list(pos), list(quat), list(scale)),
        slots=[], slot=None, components={},
    )


class TransformCacheTests(unittest.TestCase):
    def test_matches_recursive_point_through_rotated_scaled_chain(self):
        angle = math.radians(30)
        quat = (0, math.sin(angle / 2), 0, math.cos(angle / 2))
        objects = {
            "root": obj("root", pos=(10, 0, -5), quat=quat, scale=(2, 1, 1)),
            "mid": obj("mid", parent="root", pos=(1, 2, 3), scale=(1, 3, 1)),
            "leaf": obj("leaf", parent="mid", pos=(-2, 0, 4), quat=quat),
        }
        cache = world.TransformCache(objects)
        for name in objects:
            for v in ([0, 0, 0], [1, -2, 3]):
                expected = world.point(objects[name], list(v), objects)
                actual = cache.point(objects[name], list(v))
                for a, b in zip(actual, expected):
                    self.assertAlmostEqual(a, b, places=9)

    def test_cycle_and_missing_parent_errors_match(self):
        objects = {"a": obj("a", parent="b"), "b": obj("b", parent="a")}
        with self.assertRaisesRegex(ValueError, "parent cycle"):
            world.TransformCache(objects).point(objects["a"], [0, 0, 0])
        objects = {"a": obj("a", parent="ghost")}
        with self.assertRaisesRegex(ValueError, "missing parent"):
            world.TransformCache(objects).point(objects["a"], [0, 0, 0])
        objects = {"a": dict(obj("a"), trs=None)}
        with self.assertRaisesRegex(ValueError, "missing transform"):
            world.TransformCache(objects).point(objects["a"], [0, 0, 0])

    def test_decode_completeness_is_fatal_not_partial(self):
        # A corrupt batch file must fail the import, not publish a map
        # with that batch's objects silently missing.
        with self.assertRaisesRegex(ValueError, "partial map"):
            world.check_decode_complete(
                3, [["BatchObjectsCache/0-0-0.bin", "ValueError: truncated"]], 10, 5
            )
        with self.assertRaisesRegex(ValueError, "empty map"):
            world.check_decode_complete(0, [], 0, 0)
        with self.assertRaisesRegex(ValueError, "empty map"):
            world.check_decode_complete(3, [], 0, 5)
        world.check_decode_complete(3, [], 10, 5)

    def test_process_file_reports_error_and_partial_results(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "0-0-0.bin"
            path.write_bytes(b"not a tree")
            result = world._process_file(("BatchObjectsCache", str(path), [0, 0, 0]))
            self.assertIsNotNone(result["error"])
            self.assertEqual(result["points"], [])


class ExcludedCidTests(unittest.TestCase):
    def test_excluded_cids_are_counted_not_silently_skipped(self):
        excluded = sorted(world._EXCLUDED_CIDS)
        objects = {}
        for i, cid in enumerate(excluded):
            o = obj(f"excluded{i}", pos=(i, 0, 0))
            o["cid"] = cid
            objects[o["id"]] = o
        # A second placement of one excluded classId, plus a normal object.
        again = obj("excluded-again", pos=(5, 0, 0))
        again["cid"] = excluded[0]
        objects[again["id"]] = again
        objects["normal"] = obj("normal", pos=(9, 0, 0))
        result = dict(
            points=[], slots=[], anchors=[],
            stats=world.collections.Counter(), error=None,
        )
        original = world.decode_tree
        world.decode_tree = lambda b, src: objects
        try:
            world._ingest_tree(b"", "CellsCache/test.bin", [0, 0, 0], result)
        finally:
            world.decode_tree = original
        self.assertEqual(
            [point[0] for point in result["points"]], ["cid-normal"]
        )
        self.assertEqual(result["stats"]["excluded_cid:" + excluded[0]], 2)
        self.assertEqual(result["stats"]["excluded_cid:" + excluded[1]], 1)


class SlotDedupTests(unittest.TestCase):
    def test_same_slot_uid_merges_once(self):
        slots, seen = [], set()
        stats = world.collections.Counter()
        slot = [0, 0, 0, 1, 1, 1.0, "BatchObjectsCache/a.bin", "uid:0"]
        world.merge_slots(slots, [slot], seen, stats)
        world.merge_slots(slots, [list(slot)], seen, stats)
        self.assertEqual(len(slots), 1)
        self.assertEqual(stats["duplicate_slots"], 1)


class AtmosphereVolumeEvidenceTests(unittest.TestCase):
    def test_placed_volumes_are_recorded_and_unplaced_counted(self):
        placed = obj("volume", pos=(10, -20, 30), scale=(2, 3, 4))
        placed["components"]["AtmosphereVolume"] = {
            2: [b"kelpForest_Cave"],
            5: [15],
            7: [0.5],
            9: [b"\xff\x00"],
        }
        unplaced = obj("lost", pos=(0, 0, 0))
        unplaced["trs"] = None
        unplaced["components"]["AtmosphereVolume"] = {2: [b"void"]}
        objects = {o["id"]: o for o in (placed, unplaced)}
        result = dict(
            points=[], slots=[], anchors=[],
            stats=world.collections.Counter(), error=None,
        )
        original = world.decode_tree
        world.decode_tree = lambda b, src: objects
        try:
            world._ingest_tree(b"", "CellsCache/test.bin", [0, 0, 0], result)
        finally:
            world.decode_tree = original
        self.assertEqual(result["stats"]["atmosphere_volumes_unplaced"], 1)
        self.assertEqual(len(result["atmosphere"]), 1)
        instance = result["atmosphere"][0]
        self.assertEqual(instance["position_xyz"], [10, -20, 30])
        self.assertEqual(instance["scale"], [2, 3, 4])
        summary = world._atmosphere_summary(
            result["atmosphere"], {placed["cid"]: "WorldEntities/Atmosphere/Cave"}
        )
        self.assertEqual(summary["placed"], 1)
        self.assertEqual(summary["by_source"], {"CellsCache": 1})
        self.assertEqual(
            summary["by_cid"][placed["cid"]]["prefab"],
            "WorldEntities/Atmosphere/Cave",
        )
        self.assertEqual(
            summary["fields"]["2"]["string_values"], {"kelpForest_Cave": 1}
        )
        self.assertEqual(summary["fields"]["5"]["int_values"], {"15": 1})
        self.assertEqual(summary["fields"]["7"]["float_min"], 0.5)
        self.assertEqual(summary["fields"]["9"]["byte_lengths"], {"2": 1})


class RequirePrefabsTests(unittest.TestCase):
    def test_missing_hardcoded_guid_names_role_and_guid(self):
        import augment_object_catalog as catalog

        catalog.require_prefabs({"a": "Prefabs/A"}, {"a": "ion cube"})
        with self.assertRaisesRegex(
            ValueError, r"ion cube \(missing-guid\).*orange tablet \(other-guid\)"
        ):
            catalog.require_prefabs(
                {},
                {"missing-guid": "ion cube", "other-guid": "orange tablet"},
            )


if __name__ == "__main__":
    unittest.main()
