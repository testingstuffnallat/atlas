"""Small synthetic regressions for authored collider transforms and convex hulls."""

import json, tempfile, unittest
from pathlib import Path
import numpy as np
from base_planner_physics import convex_hull, physics, transform_physics


class ColliderImportTests(unittest.TestCase):
    def test_convex_cube_ignores_inner_and_coplanar_points(self):
        points = [[x, y, z] for x in (-1, 1) for y in (-1, 1) for z in (-1, 1)]
        triangles = convex_hull(points + [[0, 0, 0], [1, 0, 0]])
        self.assertEqual(len(triangles), 12)
        # Every normal must point away from an interior point.
        for a, b, c in np.asarray(triangles):
            self.assertLess(np.dot(np.cross(b - a, c - a), -a), 0)

    def test_degenerate_hull_is_explicit(self):
        with self.assertRaises(ValueError):
            convex_hull([[0, 0, 0], [1, 0, 0], [0, 0, 1], [1, 0, 1]])

    def test_part_transform_preserves_input_and_qualifies_instance_ids(self):
        original = {
            "physical_colliders": [
                {"id": "wall", "center": [1, 0, 0], "axes": np.eye(3).tolist()}
            ]
        }
        transformed = transform_physics(original, [5, 0, 0], 90)["physical_colliders"][
            0
        ]
        np.testing.assert_allclose(transformed["center"], [5, 0, -1], atol=1e-6)
        self.assertNotEqual(transformed["id"], "wall")
        self.assertEqual(original["physical_colliders"][0]["center"], [1, 0, 0])



class PhysicsViewTests(unittest.TestCase):
    def test_other_sources_in_view_are_not_read(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            go = folder / "go.json"
            go.write_text(json.dumps({"m_Name": "Root"}))
            transform = folder / "transform.json"
            transform.write_text(
                json.dumps(
                    {
                        "m_GameObject": {"m_PathID": 1},
                        "m_Father": {"m_FileID": 0, "m_PathID": 0},
                        "m_LocalPosition": {"X": 0, "Y": 0, "Z": 0},
                        "m_LocalRotation": {"X": 0, "Y": 0, "Z": 0, "W": 1},
                        "m_LocalScale": {"X": 1, "Y": 1, "Z": 1},
                    }
                )
            )
            broken = folder / "broken.json"
            broken.write_text("not json")
            rows = [
                [1, "Root", "GameObject", "CAB-root", str(go)],
                [2, "Root", "Transform", "CAB-root", str(transform)],
                [3, "Other", "GameObject", "CAB-other", str(broken)],
                [4, "Other", "Transform", "CAB-other", str(broken)],
            ]
            (folder / "asset-index.json").write_text(json.dumps(rows))
            result = physics(folder, root_override=(1, "CAB-root"))
            self.assertTrue(result["physics_complete"])
            self.assertEqual(result["physical_colliders"], [])


    def test_spawned_root_colliders_and_bounds_expand_per_instance(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            rows = []

            def add(ident, name, kind, source, document):
                path = folder / f"{source}-{ident}.txt"
                path.write_text(
                    document if isinstance(document, str) else json.dumps(document)
                )
                rows.append([ident, name, kind, source, str(path)])

            def node(go_id, transform_id, name, father, source, x=0):
                add(go_id, name, "GameObject", source, {"m_Name": name})
                add(
                    transform_id,
                    "Transform",
                    "Transform",
                    source,
                    {
                        "m_GameObject": {"m_PathID": go_id},
                        "m_Father": {"m_FileID": 0, "m_PathID": father},
                        "m_LocalPosition": {"X": x, "Y": 0, "Z": 0},
                        "m_LocalRotation": {"X": 0, "Y": 0, "Z": 0, "W": 1},
                        "m_LocalScale": {"X": 1, "Y": 1, "Z": 1},
                    },
                )

            node(1, 2, "Console", 0, "CAB-root")
            node(3, 4, "Spawner", 2, "CAB-root", x=2)
            node(6, 7, "SecondSpawner", 2, "CAB-root", x=5)
            for ident, owner in ((5, 3), (8, 6)):
                add(
                    ident,
                    "PrefabSpawn",
                    "MonoBehaviour",
                    "CAB-root",
                    "MonoBehaviour Base\n"
                    f"\tPPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = {owner}\n"
                    "\tSInt32 spawnType = 2\n"
                    "\tbool keepScale = True\n"
                    "\tbool inheritLayer = True\n"
                    "\tPPtr<GameObject> prefab\n\t\tint m_FileID = 1\n\t\tSInt64 m_PathID = 101\n",
                )
            node(101, 102, "Fabricator", 0, "CAB-fab", x=10)
            add(
                103,
                "ConstructableBounds",
                "MonoBehaviour",
                "CAB-fab",
                "MonoBehaviour Base\n"
                "\tPPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 101\n"
                "\tVector3 position\n\t\tfloat x = 0\n\t\tfloat y = 1\n\t\tfloat z = 0\n"
                "\tVector3 extents\n\t\tfloat x = 1\n\t\tfloat y = 1\n\t\tfloat z = 1\n"
                "\tQuaternion rotation\n\t\tfloat x = 0\n\t\tfloat y = 0\n\t\tfloat z = 0\n\t\tfloat w = 1\n",
            )
            (folder / "asset-index.json").write_text(json.dumps(rows))
            (folder / "render-state.json").write_text(
                json.dumps(
                    {
                        "CAB-root": {
                            "3": {"kind": "GameObject", "active": True, "layer": 7},
                            "6": {"kind": "GameObject", "active": True, "layer": 9},
                        },
                        "CAB-fab": {
                            "101": {"kind": "GameObject", "active": True, "layer": 1},
                            "104": {
                                "kind": "BoxCollider",
                                "supported": True,
                                "game_object": "101",
                                "enabled": True,
                                "trigger": False,
                                "center": [0, 0, 0],
                                "size": [2, 2, 2],
                            },
                        },
                        # Dependency source no spawn reaches: its
                        # unsupported collider is not this model's.
                        "CAB-other": {
                            "1": {"kind": "BoxCollider", "supported": False}
                        },
                    }
                )
            )
            result = physics(
                folder,
                root_override=(1, "CAB-root"),
                links={("CAB-root", 1): "CAB-fab"},
            )
            self.assertTrue(result["physics_complete"], result)
            colliders = sorted(
                result["physical_colliders"], key=lambda record: record["center"][0]
            )
            # keepScale zeroes the prefab root x=10 under each spawner.
            self.assertEqual([c["center"] for c in colliders], [[2, 0, 0], [5, 0, 0]])
            self.assertEqual(len({c["id"] for c in colliders}), 2)
            # inheritLayer: spawned subtree takes the spawner layer.
            self.assertEqual([c["layer"] for c in colliders], [7, 9])
            self.assertTrue(all(c["active"] for c in colliders))
            bounds = sorted(
                result["collision_queries"], key=lambda record: record["center"][0]
            )
            self.assertEqual([b["center"] for b in bounds], [[2, 1, 0], [5, 1, 0]])
            self.assertEqual(len({b["id"] for b in bounds}), 2)


if __name__ == "__main__":
    unittest.main()
