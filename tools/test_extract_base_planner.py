"""Import-speed regressions: merged views, index caching, parallelism.

Synthetic fixtures only; no game assets.  The golden reference for a
merged view is BundleCache.view() itself on identical prepared-batch
data, so byte-identical output is checked against the previous code
path rather than a hand-written expectation.
"""

import json
import re
import os
import struct
import threading
import time
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import extract_base_planner as planner
from extract_encyclopedia_prefabs import source_links
from model_bundle_cache import BundleCache, batches


def fake_cache(root):
    cache = BundleCache(root, root, root / "tool", "dotnet", root, None)
    # Two batches sharing a source, with a duplicate (source, PathID)
    # whose later batch must win, as in BundleCache.view().
    batch_a = (
        [
            (1, "Other", "GameObject", "CAB-b", str(root / "a/1.txt")),
            (2, "Target", "GameObject", "CAB-a", str(root / "a/2.txt")),
            (3, "Mat", "Material", "CAB-a", None),
        ],
        {"CAB-a|2": "a.obj", "CAB-b|1": "b.obj"},
        {"CAB-a": ["CAB-b"], "CAB-b": ["CAB-a"]},
        {"assets/world/target.prefab": "CAB-a"},
    )
    batch_b = (
        [
            (2, "TargetCopy", "GameObject", "CAB-a", str(root / "b/2.txt")),
            (4, "Extra", "Transform", "CAB-c", None),
        ],
        {"CAB-a|2": "b.obj", "CAB-c|4": "c.obj"},
        {"CAB-c": ["CAB-a"]},
        {"assets/world/other.prefab": "CAB-c"},
    )
    cache.entries = {
        "one.bundle": batch_a,
        "two.bundle": batch_a,
        "three.bundle": batch_b,
    }
    cache.render_states = {"CAB-a": {"2": {"active": True}}, "CAB-c": {}}
    return cache


class ViewStoreTests(unittest.TestCase):
    def test_materialised_view_is_byte_identical_to_bundle_cache_view(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cache = fake_cache(root)
            names = ["one.bundle", "three.bundle", "missing.bundle", "two.bundle"]
            refs = cache.view(names, root / "golden", "world/target.prefab")
            store = planner._ViewStore(root / "work")
            links, primary = store.materialise(
                cache, names, root / "work/views/model", "world/target.prefab"
            )
            self.assertEqual(primary, "CAB-a")
            self.assertEqual(links, source_links(root / "golden", refs))
            for name in (
                "asset-index.json",
                "mesh-index.json",
                "render-state.json",
                "primary-source",
            ):
                self.assertEqual(
                    (root / "work/views/model" / name).read_bytes(),
                    (root / "golden" / name).read_bytes(),
                    name,
                )
            # Registered rows are served without parsing the JSON again.
            with patch.object(
                planner, "_index_uncached", side_effect=AssertionError("parsed")
            ):
                rows = planner.index(root / "work/views/model")
            self.assertEqual(rows[0][3], "CAB-a")
            self.assertEqual(
                [(row[0], row[1]) for row in rows],
                [(2, "TargetCopy"), (3, "Mat"), (1, "Other"), (4, "Extra")],
            )

    def test_identical_views_share_files_and_distinct_primaries_do_not(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cache = fake_cache(root)
            store = planner._ViewStore(root / "work")
            names = ["one.bundle", "three.bundle"]
            for folder, prefab in (
                ("a", "world/target.prefab"),
                ("b", "world/target.prefab"),
                ("c", "world/other.prefab"),
            ):
                store.materialise(
                    cache, names, root / "work/views" / folder, prefab
                )
            for name in ("asset-index.json", "mesh-index.json", "render-state.json"):
                self.assertEqual(
                    os.stat(root / "work/views/a" / name).st_ino,
                    os.stat(root / "work/views/b" / name).st_ino,
                    name,
                )
            self.assertNotEqual(
                (root / "work/views/a/asset-index.json").read_bytes(),
                (root / "work/views/c/asset-index.json").read_bytes(),
            )
            self.assertEqual(
                len(list((root / "work/view-files").glob("*-asset-index.json"))), 2
            )

    def test_missing_primary_removes_stale_primary_source(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cache = fake_cache(root)
            store = planner._ViewStore(root / "work")
            folder = root / "work/views/a"
            store.materialise(cache, ["one.bundle"], folder, "world/target.prefab")
            self.assertTrue((folder / "primary-source").is_file())
            _links, primary = store.materialise(
                cache, ["one.bundle"], folder, "world/absent.prefab"
            )
            self.assertIsNone(primary)
            self.assertFalse((folder / "primary-source").exists())


class IndexCacheTests(unittest.TestCase):
    def test_index_parses_once_until_the_file_changes(self):
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary)
            rows = [[1, "A", "GameObject", "CAB-a", None]]
            (folder / "asset-index.json").write_text(json.dumps(rows))
            calls = []
            original = planner._index_uncached

            def counting(path):
                calls.append(path)
                return original(path)

            with patch.object(planner, "_index_uncached", counting):
                first = planner.index(folder)
                second = planner.index(folder)
                self.assertIs(first, second)
                self.assertEqual(len(calls), 1)
                rows.append([2, "B", "Transform", "CAB-a", None])
                (folder / "asset-index.json").write_text(json.dumps(rows))
                self.assertEqual(len(planner.index(folder)), 2)
                self.assertEqual(len(calls), 2)


class ParallelMapTests(unittest.TestCase):
    def test_results_and_progress_are_deterministic_under_parallelism(self):
        def work(item):
            time.sleep(0.02 * (8 - item))
            return item * item

        for workers in (1, 4):
            progress = []
            results = planner._parallel_map(
                work,
                range(8),
                workers,
                lambda done, item, result, error: progress.append(done),
            )
            self.assertEqual(results, [item * item for item in range(8)])
            self.assertEqual(progress, list(range(1, 9)))

    def test_earliest_input_error_wins(self):
        def work(item):
            if item in (2, 5):
                raise ValueError(item)
            time.sleep(0.01)
            return item

        with self.assertRaises(ValueError) as caught:
            planner._parallel_map(work, range(8), 4)
        self.assertEqual(caught.exception.args, (2,))

    def test_worker_count_env_override(self):
        with patch.dict(os.environ, {"ATLAS_BASE_PLANNER_WORKERS": "3"}):
            self.assertEqual(planner._worker_count(), 3)
        with patch.dict(os.environ, {"ATLAS_BASE_PLANNER_WORKERS": "99"}):
            self.assertEqual(planner._worker_count(), 8)
        with patch.dict(os.environ, {"ATLAS_BASE_PLANNER_WORKERS": "bogus"}):
            self.assertTrue(1 <= planner._worker_count() <= 4)


def skin_folder(root, bones):
    dump = root / "batch/dump/CAB-a"
    dump.mkdir(parents=True)
    renderer = dump / "7.txt"
    renderer.write_text(json.dumps({"m_Bones": bones}))
    folder = root / "view"
    folder.mkdir()
    rows = [[7, "Skin", "SkinnedMeshRenderer", "CAB-a", str(renderer)]]
    (folder / "asset-index.json").write_text(json.dumps(rows))
    return folder


class SkinWrapperTests(unittest.TestCase):
    def test_rigid_models_skip_the_skin_implementation(self):
        with tempfile.TemporaryDirectory() as temporary:
            folder = skin_folder(Path(temporary), bones=[1])
            with patch.object(
                planner, "_prepare_skin", side_effect=AssertionError("called")
            ):
                self.assertEqual(
                    planner.prepare_skin(None, folder, (1, "CAB-a")), {}
                )

    def test_same_bundle_skin_creation_is_serialised(self):
        with tempfile.TemporaryDirectory() as temporary:
            folder = skin_folder(Path(temporary), bones=[])
            active = []
            peak = []

            def impl(args, folder, root, links=None):
                active.append(1)
                peak.append(len(active))
                time.sleep(0.03)
                active.pop()
                return {"7": []}

            with patch.object(planner, "_prepare_skin", impl):
                threads = [
                    threading.Thread(
                        target=planner.prepare_skin,
                        args=(None, folder, (1, "CAB-a")),
                    )
                    for _ in range(4)
                ]
                for thread in threads:
                    thread.start()
                for thread in threads:
                    thread.join()
            self.assertEqual(max(peak), 1)

    def test_different_bundles_prepare_skin_in_parallel(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            folders = [skin_folder(root / name, bones=[]) for name in ("a", "b")]
            barrier = threading.Barrier(2)

            def impl(args, folder, root_override, links=None):
                barrier.wait(timeout=5)
                return {}

            with patch.object(planner, "_prepare_skin", impl):
                threads = [
                    threading.Thread(
                        target=planner.prepare_skin,
                        args=(None, folder, (1, "CAB-a")),
                    )
                    for folder in folders
                ]
                for thread in threads:
                    thread.start()
                for thread in threads:
                    thread.join(timeout=10)
            self.assertFalse(any(thread.is_alive() for thread in threads))


class MeshCacheTests(unittest.TestCase):
    def write_mesh(self, path):
        points = [0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 1]
        path.write_bytes(
            b"ATLAS3D1"
            + struct.pack("<II6f", 3, 3, 0, 0, 0, 1, 1, 0)
            + struct.pack("<18f", *points)
            + struct.pack("<3I", 0, 1, 2)
        )

    def test_read_mesh_returns_mutation_isolated_copies(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "part.bin"
            self.write_mesh(path)
            first, _faces = planner.read_mesh(path)
            first[0, 0] = 99
            second, _faces = planner.read_mesh(path)
            self.assertEqual(second[0, 0], 0)

    def test_concurrent_combine_to_same_path_is_not_corrupted(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            part = root / "part.bin"
            self.write_mesh(part)
            output = root / "combined.bin"
            bounds = []
            threads = [
                threading.Thread(
                    target=lambda: bounds.append(
                        planner.combine([(part, [0, 0, 0], 0)], output)
                    )
                )
                for _ in range(4)
            ]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join()
            self.assertEqual(bounds, [[0.0, 0.0, 0.0, 1.0, 1.0, 0.0]] * 4)
            points, faces = planner.read_mesh(output)
            self.assertEqual((len(points), len(faces)), (3, 3))


class PrepareBundlesTests(unittest.TestCase):
    def test_split_prepare_preserves_grouping_and_merges_entries(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            bundles = root / "bundles"
            bundles.mkdir()
            names = []
            for i in range(50):
                name = "bundle-%02d.bundle" % i
                (bundles / name).write_bytes(b"x" * (i + 1))
                names.append(name)
            cache = BundleCache(
                root / "cache", bundles, root / "tool", "dotnet", root, None
            )
            barrier = threading.Barrier(2)
            calls = []

            class FakePart:
                def __init__(self, *args, **kwargs):
                    self.entries = {}
                    self.render_states = {}
                    self.groups = []

                def prepare(self, assigned, universe=None):
                    barrier.wait(timeout=5)  # both calls in flight together
                    calls.append((list(assigned), list(universe)))
                    self.entries = {name: (name,) for name in assigned}
                    self.render_states = {assigned[0]: {}}
                    self.groups = [assigned[0]]

            planner._prepare_bundles(cache, names, 4, factory=FakePart)
            self.assertEqual(len(calls), 2)
            assigned = [set(call[0]) for call in calls]
            self.assertFalse(assigned[0] & assigned[1])
            self.assertEqual(assigned[0] | assigned[1], set(names))
            for _assigned, universe in calls:
                self.assertEqual(universe, names)
            # Each assigned set is a union of whole original batch groups,
            # so prepare() regrouping/cache keys cannot change.
            groups = [
                {path.name for path in group}
                for group in batches([bundles / name for name in names])
            ]
            self.assertEqual(len(groups), 3)
            for group in groups:
                self.assertTrue(
                    any(group <= call_assigned for call_assigned in assigned)
                )
            self.assertEqual(set(cache.entries), set(names))
            self.assertEqual(len(cache.groups), 2)

    def test_two_workers_use_a_single_prepare(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cache = BundleCache(root, root, root / "tool", "dotnet", root, None)
            calls = []
            cache.prepare = lambda names, universe=None: calls.append(names)
            planner._prepare_bundles(cache, ["a.bundle"], 2)
            self.assertEqual(calls, [["a.bundle"]])


class InstalledIndexCacheTests(unittest.TestCase):
    def test_sibling_consumers_use_cached_index_only_during_extract(self):
        import base_planner_physics
        import base_planner_skin
        import extract_encyclopedia_prefabs

        modules = [
            extract_encyclopedia_prefabs,
            base_planner_physics,
            base_planner_skin,
        ]
        originals = [module.index for module in modules]
        with planner._installed_index_cache():
            for module in modules:
                self.assertIs(module.index, planner.index)
        for module, original in zip(modules, originals):
            self.assertIs(module.index, original)

    def test_extract_restores_index_when_it_fails(self):
        import extract_encyclopedia_prefabs

        original = extract_encyclopedia_prefabs.index
        with patch.object(planner, "_extract", side_effect=ValueError("boom")):
            with self.assertRaises(ValueError):
                planner.extract(None)
        self.assertIs(extract_encyclopedia_prefabs.index, original)


class LadderMeshPartsTests(unittest.TestCase):
    def test_built_ladder_halves_replace_the_ghost_model(self):
        # Base.Build*Geometry spawns a Top piece in the lower cell and
        # a Bottom piece in the upper cell. Combining only one half, or
        # falling back to the Habitat Builder ghost, loses the built
        # ladder's material and alignment.
        paths = {
            key: Path(key + ".bin")
            for key in (
                "RoomLadderTop",
                "RoomLadderBottom",
                "LargeRoomLadderTop",
                "LargeRoomLadderBottom",
                "CorridorIShapeLadderTop",
                "CorridorIShapeLadderBottom",
            )
        }
        variants = planner.ladder_mesh_parts(paths, [5.0, 3.5, 5.0])
        self.assertEqual(set(variants), {"Room", "LargeRoom", "Corridor"})
        for owner, parts in variants.items():
            self.assertEqual([part[1] for part in parts], [[0, 0, 0], [0, 3.5, 0]])
            self.assertEqual([part[2] for part in parts], [0, 0])
        self.assertEqual(
            [part[0].name for part in variants["Room"]],
            ["RoomLadderTop.bin", "RoomLadderBottom.bin"],
        )
        # A missing half must not produce a one-sided variant that
        # looks complete; the caller keeps the fallback mesh instead.
        del paths["LargeRoomLadderBottom"]
        variants = planner.ladder_mesh_parts(paths, [5.0, 3.5, 5.0])
        self.assertNotIn("LargeRoom", variants)


class FloorplanTests(unittest.TestCase):
    def write_mesh(self, root, name, triangles):
        points = []
        faces = []
        for triangle in triangles:
            faces.extend(range(len(points), len(points) + 3))
            points.extend(triangle)
        path = root / name
        payload = b"ATLAS3D1" + struct.pack(
            "<II6f", len(points), len(faces), -5, -2, -5, 5, 2, 5
        )
        for point in points:
            payload += struct.pack("<6f", *point, 0, 1, 0)
        payload += struct.pack("<%dI" % len(faces), *faces)
        path.write_bytes(payload)
        return path

    def test_projection_unions_shape_and_keeps_hole_and_ports(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            # A square ring, like a moonpool opening: four trapezoids
            # around a 2x2 hole, plus a vertical triangle with no
            # top-down area.
            ring = [
                [(-2, 1, -2), (2, 1, -2), (1, 1, -1)],
                [(-2, 1, -2), (1, 1, -1), (-1, 1, -1)],
                [(2, 1, -2), (2, 1, 2), (1, 1, 1)],
                [(2, 1, -2), (1, 1, 1), (1, 1, -1)],
                [(2, 1, 2), (-2, 1, 2), (-1, 1, 1)],
                [(2, 1, 2), (-1, 1, 1), (1, 1, 1)],
                [(-2, 1, 2), (-2, 1, -2), (-1, 1, -1)],
                [(-2, 1, 2), (-1, 1, -1), (-1, 1, 1)],
                [(0, -2, 0), (0, 2, 0), (1, 0, 0)],
            ]
            mesh = self.write_mesh(root, "ring.bin", ring)
            ports = [
                {
                    "position": [2.5, 0, 0],
                    "normal": [1, 0, 0],
                    "kind": "connection",
                }
            ]
            floorplan = planner.floorplan_from_geometry(
                [(mesh, [10, 0, 20], 0)], ports
            )
            self.assertEqual(len(floorplan["polygons"]), 1)
            polygon = floorplan["polygons"][0]
            self.assertEqual(
                sorted(polygon["exterior"]),
                [[8.0, 18.0], [8.0, 22.0], [12.0, 18.0], [12.0, 22.0]],
            )
            self.assertEqual(
                sorted(polygon["holes"][0]),
                [[9.0, 19.0], [9.0, 21.0], [11.0, 19.0], [11.0, 21.0]],
            )
            self.assertEqual(floorplan["ports"], ports)
            self.assertEqual(floorplan["y_bounds"], [-2.0, 2.0])

    def test_structural_and_interior_floorplan_classification(self):
        self.assertEqual(planner.FLOORPLAN_VERSION, 6)
        rust = (
            Path(__file__).resolve().parents[1]
            / "src"
            / "base_planner_rules.rs"
        ).read_text()
        match = re.search(r"pub const FLOORPLAN_VERSION: u64 = (\d+);", rust)
        self.assertIsNotNone(match)
        self.assertEqual(int(match.group(1)), planner.FLOORPLAN_VERSION)
        self.assertEqual(
            planner.floorplan_class("Miscellaneous", "base_cell"),
            "structural",
        )
        self.assertEqual(
            planner.floorplan_class("BasePieces", "face", "BaseHatch", "Hatch"),
            "exterior",
        )
        self.assertTrue(planner.floorplan_piece("BasePieces", "base_cell"))
        self.assertTrue(planner.floorplan_piece("ExteriorModules", "exterior"))
        for group, kind in [
            ("BasePieces", "face"),
            ("BasePieces", "module"),
            ("InteriorModules", "interior"),
            ("InteriorPieces", "module"),
            ("InteriorPieces", "face"),
            ("Miscellaneous", "interior"),
            ("Miscellaneous", "face"),
        ]:
            self.assertFalse(planner.floorplan_piece(group, kind))
            self.assertTrue(planner.interior_floorplan_piece(group, kind))

    def test_floorplan_cleanup_removes_strips_and_seam_holes(self):
        from shapely.geometry import Polygon

        main = Polygon(
            [(0, 0), (10, 0), (10, 0), (10, 10), (5, 10), (0, 10)],
            holes=[
                [(1, 1), (1.1, 1), (1.1, 1.1), (1, 1.1)],
                [(4, 4), (6, 4), (6, 6), (4, 6)],
            ],
        )
        strip = Polygon([(0, 11), (4, 11), (4, 11.05), (0, 11.05)])
        records = planner._clean_floorplan_polygons([main, strip])
        self.assertEqual(len(records), 1)
        self.assertEqual(len(records[0]["holes"]), 1)
        self.assertEqual(records[0]["exterior"].count([10.0, 0.0]), 1)
        self.assertNotIn([5.0, 10.0], records[0]["exterior"])

    def test_floorplan_validation_names_piece_and_counts(self):
        piece = {
            "tech": "BaseRoom",
            "name": "Multipurpose room",
            "builder_group": "BasePieces",
            "kind": "base_cell",
            "bounds": [0, -1, 0, 10, 1, 10],
            "grid_cells": [[1, 0, 1]],
            "floorplan": {"polygons": [], "ports": [], "y_bounds": [0, 0]},
        }
        with self.assertRaisesRegex(ValueError, "Multipurpose room.*BaseRoom"):
            planner.validate_floorplans([piece])
        piece["floorplan"] = {
            "polygons": [
                {
                    "exterior": [[0, 0], [10, 0], [10, 10], [0, 10]],
                    "holes": [[[4, 4], [6, 4], [6, 6], [4, 6]]],
                }
            ],
            "ports": [
                {"position": [10, 0, 5], "normal": [1, 0, 0], "kind": "connection"}
            ],
            "y_bounds": [-1, 1],
        }
        self.assertEqual(
            planner.validate_floorplans([piece]),
            {
                "structural_pieces": 1,
                "exterior_pieces": 0,
                "interior_pieces": 0,
                "footprints": 1,
                "interior_footprints": 0,
                "variant_footprints": 0,
                "partition_footprints": 0,
                "connection_footprints": 0,
                "zero_geometry_pieces": 0,
                "polygons": 1,
                "holes": 1,
                "ports": 1,
            },
        )

    def test_floorplan_validation_counts_interior_and_zero_geometry(self):
        interior = {
            "tech": "Fabricator",
            "name": "Fabricator",
            "builder_group": "InteriorModules",
            "kind": "interior",
            "bounds": [-0.5, 0, -0.5, 0.5, 1, 0.5],
            "grid_cells": [],
            "floorplan": {
                "polygons": [
                    {
                        "exterior": [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]],
                        "holes": [],
                    }
                ],
                "ports": [],
                "y_bounds": [0, 1],
            },
        }
        sign = {
            "tech": "Sign",
            "name": "Sign",
            "builder_group": "Miscellaneous",
            "kind": "interior",
            "bounds": [0, 0, 0, 0, 0, 0],
            "grid_cells": [],
            "floorplan": {"polygons": [], "ports": [], "y_bounds": [0, 0]},
        }
        counts = planner.validate_floorplans([interior, sign])
        self.assertEqual(counts["interior_pieces"], 2)
        self.assertEqual(counts["interior_footprints"], 1)
        self.assertEqual(counts["zero_geometry_pieces"], 1)

    def test_floorplan_validation_variants_partitions_and_caps(self):
        record = {
            "polygons": [
                {
                    "exterior": [[-1, -1], [1, -1], [1, 1], [-1, 1]],
                    "holes": [],
                }
            ],
            "ports": [],
            "y_bounds": [-1, 1],
        }
        piece = {
            "tech": "BaseHatch",
            "name": "Hatch",
            "builder_group": "BasePieces",
            "kind": "face",
            "face_type": "Hatch",
            "bounds": [-1, -1, -1, 1, 1, 1],
            "grid_cells": [],
            "floorplan": record,
            "mesh_variants": {"Room": "room.bin", "Corridor": "corridor.bin"},
            "floorplan_variants": {"Room": record, "Corridor": record},
            "partition_meshes": {"PartitionCentralI": "partition.bin"},
            "partition_floorplans": {"PartitionCentralI": record},
            "mesh_parts": [{"connection_floorplan": record}],
        }
        counts = planner.validate_floorplans([piece])
        self.assertEqual(counts["exterior_pieces"], 1)
        self.assertEqual(counts["variant_footprints"], 2)
        self.assertEqual(counts["partition_footprints"], 1)
        self.assertEqual(counts["connection_footprints"], 1)

        missing = dict(piece)
        missing["floorplan_variants"] = {"Room": record}
        with self.assertRaisesRegex(ValueError, "variant keys differ"):
            planner.validate_floorplans([missing])
        with self.assertRaisesRegex(ValueError, "duplicate tech"):
            planner.validate_floorplans([piece, piece])

        too_many_ports = dict(piece)
        too_many_ports["floorplan"] = {
            **record,
            "ports": [
                {"position": [0, 0, 0], "normal": [1, 0, 0], "kind": "connection"}
            ]
            * 65,
        }
        with self.assertRaisesRegex(ValueError, "exceeds polygon/port limits"):
            planner.validate_floorplans([too_many_ports])

    def test_floorplan_is_catalogue_owned_in_split(self):
        result = {
            "schema_version": 1,
            "pieces": [
                {
                    "tech": "BaseRoom",
                    "floorplan": {"polygons": [{"exterior": [[0, 0]]}]},
                    "floorplan_variants": {"Room": {"polygons": []}},
                    "partition_floorplans": {"PartitionCentralI": {"polygons": []}},
                    "opening_connection_floorplan": {"polygons": []},
                    "integrity": 3,
                }
            ],
            "recipes": [],
            "rules": {},
        }
        catalogue = planner.split_document(result, "builder-catalogue")
        rules = planner.split_document(result, "placement-rules")
        self.assertEqual(catalogue["floorplan_version"], planner.FLOORPLAN_VERSION)
        for field in (
            "floorplan",
            "floorplan_variants",
            "partition_floorplans",
            "opening_connection_floorplan",
        ):
            self.assertIn(field, catalogue["pieces"][0])
            self.assertNotIn(field, rules["pieces"][0])


class AssemblyVariantTests(unittest.TestCase):
    def test_waterpark_combo_variants_not_overwritten_by_duplicate_tail(self):
        source = Path(planner.__file__).read_text()
        # A duplicated assembly tail reset mesh_variants after building
        # the WaterPark ceiling/floor combos, leaving only plain owner
        # variants in the catalogue (solid aquarium tops, stacked caps).
        self.assertEqual(source.count("mesh_variants = {}"), 1)
        self.assertIn('variant_key = f"{owner}:{ceiling_name}:{floor_name}"', source)

    def test_reactor_under_dome_variants_declared(self):
        source = Path(planner.__file__).read_text()
        self.assertIn('"BaseBioReactor": {"UnderDome": "RoomBioReactorUnderDome"}', source)
        self.assertIn(
            '"BaseNuclearReactor": {"UnderDome": "RoomNuclearReactorUnderDome"}', source
        )
        # Every mesh variant needs a floorplan variant with the same
        # key (validate_floorplans); UnderDome must not be excluded.
        self.assertNotIn('owner != "UnderDome"', source)


class CorridorFaceSlotsTests(unittest.TestCase):
    def caps(self):
        return [
            {"position": [0, 0, 2.5], "normal": [0, 0, 1], "kind": "connection"},
            {"position": [0, 0, -2.5], "normal": [0, 0, -1], "kind": "connection"},
        ]

    def test_missing_corridor_definition_adds_no_slots(self):
        walls = planner.corridor_face_slots(
            self.caps(), ["North", "South"], [], [0, 0, 0], [5, 3, 5], [1, 1, 1]
        )
        self.assertEqual(len(walls), 2)
        self.assertEqual([w["face_types"] for w in walls], [[], []])

    def test_solid_side_face_appends_wall_slot(self):
        faces = [
            {"direction": "East", "face": "Window"},
            {"direction": "East", "face": "Hatch"},
            {"direction": "North", "face": "BulkheadClosed"},
            {"direction": "Below", "face": "Solid"},
        ]
        walls = planner.corridor_face_slots(
            self.caps(), ["North", "South"], faces, [0, 0, 0], [5, 3, 5], [1, 1, 1]
        )
        self.assertEqual(walls[0]["face_types"], ["BulkheadClosed"])
        self.assertEqual(len(walls), 3)
        self.assertEqual(walls[2]["kind"], "wall")
        self.assertEqual(walls[2]["face_types"], ["Window", "Hatch"])
        self.assertEqual(walls[2]["position"], [2.5, 0, 0])

    def test_cap_parts_skip_solid_top_bottom_and_side_slots(self):
        # Regression: cap geometry iterated every wall slot, and
        # its yaw map has no (0, 1, 0) top normal, so a corridor
        # with authored top/bottom faces raised KeyError (0, 1, 0).
        faces = [
            {"direction": "Above", "face": "Window"},
            {"direction": "Above", "face": "Hatch"},
            {"direction": "Below", "face": "Hatch"},
            {"direction": "East", "face": "Window"},
        ]
        walls = planner.corridor_face_slots(
            self.caps(), ["North", "South"], faces, [0, 0, 0], [5, 3, 5], [1, 1, 1]
        )
        parts = planner.corridor_cap_parts(walls, "cap.bin")
        self.assertEqual(len(parts), len(walls))
        self.assertEqual(parts[0], ("cap.bin", [0, 0, 0], 0))
        self.assertEqual(parts[1], ("cap.bin", [0, 0, 0], 180))
        self.assertTrue(all(part[0] is None for part in parts[2:]))

    def test_assemble_does_not_shadow_face_types_enum(self):
        # Regression: assemble() assigned a local `face_types` for
        # corridor slots, making its earlier read of the enclosing
        # FaceType enumeration an UnboundLocalError on every piece.
        import ast
        import inspect

        tree = ast.parse(inspect.getsource(planner._extract))
        assemble = next(
            node
            for node in ast.walk(tree)
            if isinstance(node, ast.FunctionDef) and node.name == "assemble"
        )
        assigned = {
            target.id
            for node in ast.walk(assemble)
            if isinstance(node, ast.Assign)
            for target in node.targets
            if isinstance(target, ast.Name)
        }
        self.assertNotIn("face_types", assigned)


if __name__ == "__main__":
    unittest.main()


class WorkerCountTests(unittest.TestCase):
    def test_scheduled_cap(self):
        import extract_base_planner as bp  # noqa

        with patch.dict(os.environ, {}, clear=True):
            self.assertLessEqual(bp._worker_count(scheduled=True), 3)
            self.assertGreaterEqual(bp._worker_count(scheduled=False), 1)

    def test_env_override_wins(self):
        import extract_base_planner as bp  # noqa

        with patch.dict(os.environ, {"ATLAS_BASE_PLANNER_WORKERS": "5"}):
            self.assertEqual(bp._worker_count(scheduled=True), 5)
