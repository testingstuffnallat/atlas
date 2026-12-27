import hashlib
import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
import map_artifacts as artifacts
from game_profile import profile_for_id


def write_sparse(path, size):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("wb") as stream:
        stream.truncate(size)


def make_grid(folder, identity="full-4m"):
    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    resolution = artifacts.BY_ID[identity]["raster_resolution"]
    cells = resolution * resolution
    (folder / "metadata.json").write_text(
        json.dumps({"width": resolution, "height": resolution})
    )
    write_sparse(folder / "biomes.bin", cells)
    for name in artifacts.DEPTH_FILES:
        write_sparse(folder / name, cells * 4)
    write_sparse(folder / "cave-interval-offsets.bin", (cells + 1) * 4)
    write_sparse(folder / "cave-intervals.bin", 16)
    write_sparse(folder / "small-cave-groups.bin", 2)
    write_sparse(folder / "small-cave-surface-groups.bin", cells)
    write_sparse(folder / "small-cave-surface-ceilings.bin", cells * 4)
    return folder


def make_mesh(folder, detail=4.0):
    folder = Path(folder)
    (folder / "mesh3d").mkdir(parents=True, exist_ok=True)
    terrain = folder / "mesh3d/terrain.bin"
    terrain.write_bytes(
        b"ATLAS3D1" + struct.pack("<II", 3, 3) + b"\0" * 24
        + b"\0" * (3 * 24) + struct.pack("<III", 0, 1, 2)
    )
    (folder / "mesh3d/index.json").write_text(json.dumps({
        "version": 1, "vertices": 3, "triangles": 1,
        "detail_metres": detail, "tiles": [],
    }))
    return terrain


def make_colours(folder, terrain, types=(1,)):
    folder = Path(folder)
    (folder / "terrain-colours").mkdir(parents=True, exist_ok=True)
    colours = folder / "terrain-colours"
    (colours / "a.png").write_bytes(b"png-bytes")
    materials = [
        {"type": kind, "main": "a.png"} for kind in types
    ]
    (colours / "index.json").write_text(json.dumps({
        "version": 1,
        "materials": materials,
        "vertex_count": 3,
        "index_count": 3,
        "geometry_signature": artifacts.geometry_signature(terrain),
        "source_mesh_sha256": hashlib.sha256(
            terrain.read_bytes()
        ).hexdigest(),
    }))
    (colours / "vertex-types.bin").write_bytes(bytes([types[0]] * 3))
    (colours / "material-sampling.json").write_text("{}")
    return colours


def make_profile(root, identity="full-4m"):
    folder = Path(root) / "map-imports" / identity
    make_grid(folder, identity)
    terrain = make_mesh(folder, artifacts.BY_ID[identity]["cell_metres"])
    make_colours(folder, terrain)
    (folder / "profile.json").write_text(json.dumps({
        "id": identity, "mesh_ready": True, "textures_ready": True,
        "source_fingerprint": "fingerprint",
    }))
    return folder


class SpecAndPlan(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "data"
        self.root.mkdir()

    def test_parse_spec_validation(self):
        spec = artifacts.parse_spec(
            '{"action":"import","artifacts":'
            '[{"kind":"mapping","id":"full-1m"},{"kind":"palette"}]}'
        )
        self.assertEqual(spec["artifacts"][1]["id"], "palette")
        self.assertTrue(spec["regenerate_dependents"])
        with self.assertRaisesRegex(ValueError, "no separate grid"):
            artifacts.parse_spec({
                "action": "import",
                "artifacts": [{"kind": "grids", "id": "full-half"}],
            })
        empty = {"action": "import", "artifacts": []}
        with self.assertRaisesRegex(ValueError, "no artifacts"):
            artifacts.parse_spec(empty)
        self.assertEqual(
            artifacts.parse_spec(empty, allow_empty=True)["artifacts"], []
        )
        self.assertEqual(
            artifacts.plan(self.root, empty, allow_empty=True)["generate"], []
        )
        with self.assertRaisesRegex(ValueError, "Unknown map artifact"):
            artifacts.parse_spec({
                "action": "import",
                "artifacts": [{"kind": "mesh", "id": "full-9m"}],
            })

    def test_mapping_auto_includes_mesh_and_palette_grouped_by_source(self):
        planned = artifacts.plan(self.root, {
            "action": "import",
            "artifacts": [
                {"kind": "grids", "id": "full-4m"},
                {"kind": "grids", "id": "full-1m"},
                {"kind": "mesh", "id": "full-half"},
                {"kind": "mapping", "id": "full-half"},
                {"kind": "mesh", "id": "mini2-2m"},
            ],
        })
        keys = [entry["key"] for entry in planned["generate"]]
        self.assertIn("map-artifact:mesh:full-half", keys)
        self.assertIn("map-artifact:palette", keys)
        self.assertIn("map-artifact:mapping:full-half", keys)
        self.assertEqual(
            planned["groups"]["full"],
            {"grids": ["full-4m", "full-1m"], "meshes": ["full-half"]},
        )
        self.assertEqual(planned["groups"]["mini2"]["meshes"], ["mini2-2m"])
        self.assertTrue(planned["requires_world_seed"])
        self.assertTrue(planned["palette_overlaps_terrain"])

    def test_below_zero_rejects_mini2_but_allows_delete(self):
        with self.assertRaisesRegex(ValueError, "Mini2 Scanner"):
            artifacts.plan(
                self.root,
                {"action": "import",
                 "artifacts": [{"kind": "mesh", "id": "mini2-1m"}]},
                scanner=False,
            )
        planned = artifacts.plan(
            self.root,
            {"action": "delete",
             "artifacts": [{"kind": "mesh", "id": "mini2-1m"}]},
            scanner=False,
        )
        self.assertEqual(planned["delete"][0]["key"],
                         "map-artifact:mesh:mini2-1m")

    def _ready_mapping_and_depth(self):
        make_profile(self.root)
        artifacts.migrate(self.root)
        depth = artifacts.artifact_path(
            self.root, "mesh-depth", "full-4m", "full-4m"
        )
        depth.mkdir(parents=True)
        (depth / "heights-000.bin.z").write_bytes(b"strip")
        (depth / "manifest.json").write_text(json.dumps({
            "version": 1, "resolution": 4096, "cell_metres": 4.0,
            "profile_width": 1024, "profile_height": 1024,
            "strips": [{"file": "heights-000.bin.z", "bytes": 5}],
        }))

    def test_mesh_reimport_regenerates_or_invalidates_mapping(self):
        self._ready_mapping_and_depth()
        planned = artifacts.plan(self.root, {
            "action": "reimport",
            "artifacts": [{"kind": "mesh", "id": "full-4m"}],
            "regenerate_dependents": True,
        })
        self.assertIn(
            "map-artifact:mapping:full-4m",
            [e["key"] for e in planned["generate"]],
        )
        self.assertIn(
            "map-artifact:mesh-depth:full-4m:full-4m",
            [e["key"] for e in planned["invalidate"]],
        )
        planned = artifacts.plan(self.root, {
            "action": "reimport",
            "artifacts": [{"kind": "mesh", "id": "full-4m"}],
            "regenerate_dependents": False,
        })
        self.assertIn(
            "map-artifact:mapping:full-4m",
            [e["key"] for e in planned["invalidate"]],
        )
        self.assertNotIn(
            "map-artifact:mapping:full-4m",
            [e["key"] for e in planned["generate"]],
        )

    def test_delete_plan_is_surgical(self):
        self._ready_mapping_and_depth()
        planned = artifacts.plan(self.root, {
            "action": "delete",
            "artifacts": [{"kind": "palette"}],
        })
        self.assertEqual(
            [e["key"] for e in planned["delete"]],
            ["map-artifact:palette"],
        )
        planned = artifacts.plan(self.root, {
            "action": "delete",
            "artifacts": [{"kind": "grids", "id": "full-4m"}],
        })
        self.assertEqual(
            [e["key"] for e in planned["delete"]],
            ["map-artifact:grid:full-4m",
             "map-artifact:mesh-depth:full-4m:full-4m"],
        )
        planned = artifacts.plan(self.root, {
            "action": "delete",
            "artifacts": [{"kind": "mesh", "id": "full-4m"}],
        })
        self.assertEqual(
            {e["key"] for e in planned["delete"]},
            {"map-artifact:mesh:full-4m",
             "map-artifact:mapping:full-4m",
             "map-artifact:mesh-depth:full-4m:full-4m"},
        )

    def test_legacy_translation(self):
        spec = artifacts.legacy_profile_spec("full-half", "all", "import")
        kinds = {(e["kind"], e["id"]) for e in spec["artifacts"]}
        self.assertNotIn(("grids", "full-half"), kinds)
        self.assertIn(("mesh", "full-half"), kinds)
        self.assertIn(("mapping", "full-half"), kinds)
        spec = artifacts.legacy_profile_spec("full-4m", "textures", "delete")
        self.assertEqual(
            [(e["kind"], e["id"]) for e in spec["artifacts"]],
            [("mapping", "full-4m")],
        )
        spec = artifacts.legacy_setup_spec("full-4m", "full-1m")
        ids = {e["id"] for e in spec["artifacts"]}
        self.assertIn("full-1m", ids)  # textured mesh auto-included


class Migration(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "data"
        self.root.mkdir()

    def test_profile_migration_splits_palette_and_mapping(self):
        folder = make_profile(self.root)
        doc = artifacts.migrate(self.root)
        self.assertTrue(artifacts.ready(self.root, "grids", "full-4m"))
        self.assertTrue(artifacts.ready(self.root, "mesh", "full-4m"))
        self.assertTrue(artifacts.ready(self.root, "palette"))
        self.assertTrue(artifacts.ready(self.root, "mapping", "full-4m"))
        # Legacy retained as fallback.
        self.assertTrue((folder / "terrain-colours/index.json").exists())
        palette = json.loads(
            (artifacts.artifact_path(self.root, "palette")
             / "index.json").read_text()
        )
        self.assertNotIn("vertex_count", palette)
        self.assertEqual(palette["material_type_ids"], [1])
        self.assertTrue(palette["palette_fingerprint"])
        mapping = json.loads(
            (artifacts.artifact_path(self.root, "mapping", "full-4m")
             / "index.json").read_text()
        )
        self.assertEqual(mapping["material_type_ids"], [1])
        self.assertEqual(
            mapping["palette_fingerprint"], palette["palette_fingerprint"]
        )
        artifact = json.loads(
            (artifacts.artifact_path(self.root, "mesh", "full-4m")
             / "artifact.json").read_text()
        )
        self.assertEqual(artifact["kind"], "mesh")
        self.assertEqual(artifact["source"], "full")
        self.assertEqual(artifact["migrated_from"], "map-imports/full-4m")
        self.assertGreater(artifact["bytes"], 0)
        self.assertTrue(all(
            entry["sha256"] for entry in artifact["files"]
        ))
        self.assertTrue(doc["migrated"])

    def test_deleted_migrated_artifact_does_not_resurrect(self):
        make_profile(self.root)
        artifacts.migrate(self.root)
        artifacts.delete_artifacts(self.root, {
            "action": "delete",
            "artifacts": [{"kind": "mapping", "id": "full-4m"}],
        })
        self.assertFalse(
            artifacts.artifact_path(self.root, "mapping", "full-4m").exists()
        )
        artifacts.migrate(self.root)
        self.assertFalse(
            artifacts.artifact_path(self.root, "mapping", "full-4m").exists()
        )
        # Palette and mesh survive a mapping delete.
        self.assertTrue(artifacts.ready(self.root, "palette"))
        self.assertTrue(artifacts.ready(self.root, "mesh", "full-4m"))

    def test_ambiguous_core_is_reported_not_migrated(self):
        make_grid(self.root, "full-4m")
        make_mesh(self.root, 4.0)
        (self.root / "manifest.json").write_text("{}")
        doc = artifacts.migrate(self.root)
        self.assertFalse(
            artifacts.artifact_path(self.root, "mesh", "full-4m").exists()
        )
        self.assertTrue(any(
            entry["source"] == "core" for entry in doc["ambiguous"]
        ))

    def test_proven_core_migrates(self):
        make_grid(self.root, "full-4m")
        terrain = make_mesh(self.root, 4.0)
        make_colours(self.root, terrain)
        (self.root / "manifest.json").write_text(json.dumps({
            "terrain": {"source": "CompiledOctreesCache/LOD0",
                        "resolution": 1024},
        }))
        artifacts.migrate(self.root)
        self.assertTrue(artifacts.ready(self.root, "mesh", "full-4m"))
        self.assertTrue(artifacts.ready(self.root, "mapping", "full-4m"))

    def test_palette_fingerprint_cross_language_fixture(self):
        # Same fixture and hash as the Rust test: exotic floats,
        # unicode, nested values, null and large integers must
        # canonicalise identically in both languages.
        materials = [
            {
                "type": 7,
                "main": "café-🧪.png",
                "color": [1e-07, 1.0, -0.0, 0.30000000000000004, 0.23000000417232513],
                "nested": {"b": None, "a": [True, 123456789012345]},
            },
            {"type": 3, "cap": {"texture": "x.png", "scale": 2.5}},
        ]
        self.assertEqual(
            artifacts.palette_fingerprint(materials),
            "b11224ba827c6cd08add325c9e2ed033ff5f1b782f40417b1bc95251fa69c4dc",
        )

    def test_palette_fingerprint_tracks_png_and_types(self):
        folder = Path(self.tmp.name) / "colours"
        terrain = make_mesh(Path(self.tmp.name) / "meshroot", 4.0)
        make_colours(Path(self.tmp.name) / "meshroot", terrain)
        colours = Path(self.tmp.name) / "meshroot/terrain-colours"
        first = artifacts.palette_index(colours)
        (colours / "a.png").write_bytes(b"other-png")
        second = artifacts.palette_index(colours)
        self.assertNotEqual(
            first["palette_fingerprint"], second["palette_fingerprint"]
        )
        self.assertEqual(first["material_type_ids"], [1])
        self.assertEqual(
            artifacts.material_type_ids(
                [{"type": 3}, {"type": 1}, {"type": 3}, {}]
            ),
            [1, 3],
        )


class Execute(unittest.TestCase):
    def test_execute_generates_grouped_artifacts_and_result_keys(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / "data"
            root.mkdir()
            scratch = Path(temp) / "work"
            (scratch / "build/data").mkdir(parents=True)
            (scratch / "source-fingerprint.json").write_text("{}")
            for name in artifacts.SEED_FILES:
                (root / name).write_text("{}")
            (root / "metadata.json").write_text(
                json.dumps({"width": 1024, "height": 1024})
            )
            groups = []

            def generate(source, grid_ids, mesh_ids, seed_dir, stage_root):
                groups.append((source, grid_ids, mesh_ids))
                staged = {}
                for identity in grid_ids:
                    staged[("grids", identity)] = make_grid(
                        Path(stage_root) / ("grids-" + identity), identity
                    )
                for identity in mesh_ids:
                    folder = Path(stage_root) / ("mesh-" + identity)
                    make_mesh(
                        folder, artifacts.BY_ID[identity]["cell_metres"]
                    )
                    staged[("mesh", identity)] = folder
                return staged

            def materials():
                folder = scratch / "build/data/terrain-colours"
                terrain = (
                    artifacts.artifact_path(root, "mesh", "full-4m")
                    / "mesh3d/terrain.bin"
                )
                # Palette extraction is mesh-independent; fabricate it
                # beside a throwaway mesh record.
                holder = Path(temp) / "holder"
                holder.mkdir(exist_ok=True)
                make_colours(holder, make_mesh(holder, 4.0))
                import shutil

                if folder.exists():
                    shutil.rmtree(folder)
                shutil.copytree(holder / "terrain-colours", folder)
                return folder

            def sample(identity, mesh_folder, palette_folder, seed, stage):
                mapping = Path(stage) / "mapping"
                mapping.mkdir(parents=True)
                terrain = Path(mesh_folder) / "mesh3d/terrain.bin"
                palette = json.loads(
                    (Path(palette_folder) / "index.json").read_text()
                )
                (mapping / "vertex-types.bin").write_bytes(b"\x01\x01\x01")
                (mapping / "material-sampling.json").write_text("{}")
                (mapping / "index.json").write_text(json.dumps({
                    "version": 1, "vertex_count": 3, "index_count": 3,
                    "geometry_signature": artifacts.geometry_signature(
                        terrain
                    ),
                    "source_mesh_sha256": hashlib.sha256(
                        terrain.read_bytes()
                    ).hexdigest(),
                    "palette_fingerprint": palette["palette_fingerprint"],
                    "material_type_ids": palette["material_type_ids"],
                }))
                return mapping

            worker = SimpleNamespace(
                profile=profile_for_id("subnautica"),
                output=root,
                scratch=scratch,
                build=scratch / "build",
                check_cancel=lambda: None,
                user_cancelled=lambda: False,
                ensure_world_seed=lambda: None,
                generate_source_group=generate,
                terrain_colour_materials=materials,
                sample_mapping=sample,
                parallel_stages=lambda stages: [
                    run() for _name, run in stages
                ],
            )
            events = []
            with patch(
                "import_game.emit", side_effect=lambda **kw: events.append(kw)
            ):
                outcome = artifacts.execute(worker, {
                    "action": "import",
                    "artifacts": [
                        {"kind": "grids", "id": "full-4m"},
                        {"kind": "mesh", "id": "full-4m"},
                        {"kind": "mapping", "id": "full-4m"},
                    ],
                })
            self.assertEqual(groups, [("full", ["full-4m"], ["full-4m"])])
            self.assertTrue(artifacts.ready(root, "grids", "full-4m"))
            self.assertTrue(artifacts.ready(root, "mapping", "full-4m"))
            keys = {
                event["option"] for event in events
                if event.get("event") == "import-option-result"
                and event.get("status") == "succeeded"
            }
            self.assertEqual(keys, {
                "map-artifact:grid:full-4m",
                "map-artifact:mesh:full-4m",
                "map-artifact:palette",
                "map-artifact:mapping:full-4m",
            })
            self.assertTrue(any(
                event.get("event") == "map-artifact-measured"
                for event in events
            ))
            self.assertEqual(outcome["failed"], {})

    def test_sync_grid_metadata_uses_published_core_catalogue(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            core = {
                "game_id": "subnautica",
                "width": 0,
                "height": 0,
                "world_size": 4096.0,
                "origin": [-2048.0, 0.0, -2048.0],
                "biomes": ["void", "safeShallows"],
                "types": [
                    {"id": "first", "name": "First"},
                    {"id": "appended", "name": "Appended"},
                ],
                "sources": ["core"],
                "slot_biomes": {"1": "safeShallows"},
                "candidates": {"1": [{"entity": 1}]},
            }
            (root / "metadata.json").write_text(json.dumps(core))
            folder = artifacts.artifact_path(root, "grids", "full-4m")
            folder.mkdir(parents=True)
            stale = dict(core, width=1024, height=1024)
            stale["types"] = core["types"][:1]
            stale["sources"] = ["stale"]
            (folder / "metadata.json").write_text(json.dumps(stale))
            (folder / "artifact.json").write_text(json.dumps({
                "version": 1,
                "kind": "grids",
                "id": "full-4m",
                "bytes": 10,
                "files": [{
                    "path": "metadata.json",
                    "bytes": 10,
                    "sha256": "stale",
                }],
                "source_fingerprint": "kept",
            }))

            outcome = artifacts.sync_grid_metadata(root)

            self.assertEqual(outcome, {"synced": ["full-4m"], "skipped": []})
            synced = json.loads((folder / "metadata.json").read_text())
            expected = dict(core, width=1024, height=1024)
            self.assertEqual(synced, expected)
            artifact = json.loads((folder / "artifact.json").read_text())
            entry = artifact["files"][0]
            self.assertEqual(entry["bytes"], (folder / "metadata.json").stat().st_size)
            self.assertEqual(
                entry["sha256"],
                hashlib.sha256((folder / "metadata.json").read_bytes()).hexdigest(),
            )
            self.assertEqual(artifact["bytes"], entry["bytes"])
            self.assertEqual(artifact["source_fingerprint"], "kept")


if __name__ == "__main__":
    unittest.main()
