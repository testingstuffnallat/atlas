"""Optimized skins inside plain PrefabSpawn separate roots."""

import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

from base_planner_skin import _probe_sha256, prepare_skin


class SpawnedSkinTests(unittest.TestCase):
    def test_skinned_spawned_root_poses_under_spawner(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            batch = root / "batch"
            dump = batch / "dump" / "bundle_export"
            view = root / "view"
            view.mkdir(parents=True)
            rows = []

            def add(ident, name, kind, source, document):
                folder = dump / source
                folder.mkdir(parents=True, exist_ok=True)
                path = folder / f"{ident}.txt"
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
            add(
                5,
                "PrefabSpawn",
                "MonoBehaviour",
                "CAB-root",
                "MonoBehaviour Base\n"
                "\tPPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 3\n"
                "\tSInt32 spawnType = 2\n"
                "\tbool keepScale = True\n"
                "\tPPtr<GameObject> prefab\n\t\tint m_FileID = 1\n\t\tSInt64 m_PathID = 101\n",
            )
            node(101, 102, "Fabricator", 0, "CAB-fab", x=10)
            add(
                103,
                "SkinnedMeshRenderer",
                "SkinnedMeshRenderer",
                "CAB-fab",
                {
                    "m_PathID": 103,
                    "m_GameObject": {"m_PathID": 101},
                    "m_Bones": [],
                    "m_Mesh": {"m_FileID": 0, "m_PathID": 104},
                    "m_Materials": [{"m_FileID": 0, "m_PathID": 106}],
                },
            )
            mesh = root / "mesh.obj"
            mesh.write_text("v 0 0 0\nv -1 0 0\nv 0 0 1\nf 1 2 3\n")
            (view / "asset-index.json").write_text(json.dumps(rows))
            (view / "mesh-index.json").write_text(
                json.dumps({"CAB-fab|104": str(mesh)})
            )
            (view / "render-state.json").write_text(json.dumps({}))

            staged = batch / "bundles" / "bundle"
            staged.parent.mkdir(parents=True)
            staged.write_bytes(b"bundle")
            probe = root / "SchemaProbe.dll"
            probe.write_bytes(b"probe")
            signature = hashlib.sha256(
                json.dumps(
                    [
                        1,
                        staged.name,
                        staged.stat().st_size,
                        staged.stat().st_mtime_ns,
                        _probe_sha256(probe),
                    ]
                ).encode()
            ).hexdigest()
            identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]
            output = batch / "skin-states" / (signature + ".json")
            output.parent.mkdir(parents=True)
            output.write_text(
                json.dumps(
                    {
                        "CAB-fab": {
                            "104": {
                                "kind": "Mesh",
                                "bind_pose": [identity],
                                "bone_hashes": [42],
                                "vertex_count": 3,
                                "skin": [
                                    {
                                        "weight": [1, 0, 0, 0],
                                        "bone_index": [0, 0, 0, 0],
                                    }
                                ]
                                * 3,
                            },
                            "150": {
                                "kind": "Animator",
                                "game_object": "101",
                                "avatar": {"file_id": 0, "path_id": "200"},
                            },
                            "200": {
                                "kind": "Avatar",
                                "skeleton": {
                                    "m_AvatarSkeleton": {
                                        "m_Node": [{"m_ParentId": -1}],
                                        "m_ID": [42],
                                    },
                                    "m_DefaultPose": {
                                        "m_X": [
                                            {
                                                "t": {"X": 0, "Y": 0, "Z": 0},
                                                "q": {
                                                    "X": 0,
                                                    "Y": 0,
                                                    "Z": 0,
                                                    "W": 1,
                                                },
                                                "s": {"X": 1, "Y": 1, "Z": 1},
                                            }
                                        ]
                                    },
                                },
                            },
                        }
                    }
                )
            )
            args = SimpleNamespace(
                schema_probe=probe,
                dotnet="dotnet",
                assetstudio=root / "AssetStudio.dll",
            )
            result = prepare_skin(
                args, view, (1, "CAB-root"), links={("CAB-root", 1): "CAB-fab"}
            )
            self.assertEqual(len(result), 1)
            (key, points), = result.items()
            self.assertTrue(key.startswith("CAB-fab|103|"), key)
            # keepScale zeroes the prefab root x=10 under the spawner
            # at x=2; the Animator world carries the posed skin there.
            self.assertEqual(
                points, [[2.0, 0.0, 0.0], [3.0, 0.0, 0.0], [2.0, 0.0, 1.0]]
            )


if __name__ == "__main__":
    unittest.main()
