from test_support import data_file

"""Analytic coordinate/projection tests and bundled Aurora geometry integrity."""
from pathlib import Path
import json, math, tempfile, unittest
import numpy as np
from extract_aurora_shape import local_matrix, silhouette, load_scene

BASE = Path(__file__).resolve().parents[1]


class AuroraShapeTests(unittest.TestCase):
    def test_unity_transform_scale_rotation_translation(self):
        q = math.sqrt(0.5)
        t = {
            "m_LocalPosition": dict(X=4, Y=5, Z=6),
            "m_LocalRotation": dict(X=0, Y=q, Z=0, W=q),
            "m_LocalScale": dict(X=2, Y=2, Z=2),
        }
        np.testing.assert_allclose(
            local_matrix(t) @ np.array([1, 0, 0, 1]), [4, 5, 4, 1], atol=1e-6
        )

    def test_actual_triangle_union_keeps_concavity_and_undoes_obj_x(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "mesh.obj"
            p.write_text(
                "v 0 0 0\nv -2 0 0\nv -2 0 1\nv -1 0 1\nv -1 0 2\nv 0 0 2\nf 1 2 4\nf 2 3 4\nf 1 4 6\nf 4 5 6\n"
            )
            rings, report = silhouette([(p, np.eye(4))])
            self.assertAlmostEqual(report["projected_area_m2"], 3)
            self.assertEqual(len(rings), 1)
            self.assertTrue(all(x >= 0 and z >= 0 for x, z in rings[0]))

    def test_scene_path_ids_do_not_alias_shared_assets(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "assets.xml").write_text(
                "<Assets><Asset><Name>SceneTransform</Name><Type>Transform</Type><PathID>1</PathID><Source>CAB-scene</Source></Asset><Asset><Name>SharedTransform</Name><Type>Transform</Type><PathID>1</PathID><Source>CAB-scene.sharedAssets</Source></Asset></Assets>"
            )
            d = {
                "type": "Transform",
                "m_PathID": 1,
                "m_Father": {"m_FileID": 0, "m_PathID": 0},
                "m_GameObject": {"m_FileID": 0, "m_PathID": 20, "Name": "Aurora"},
                "m_LocalPosition": {"X": 764},
            }
            (root / "SceneTransform.txt").write_text(json.dumps(d))
            d["m_LocalPosition"]["X"] = -999
            (root / "SharedTransform.txt").write_text(json.dumps(d))
            ts, _, gs = load_scene(root)
            self.assertEqual(ts[1]["m_LocalPosition"]["X"], 764)
            self.assertEqual(gs[20]["m_Name"], "Aurora")

    def test_bundled_both_states_and_transform_evidence(self):
        d = json.loads((data_file("aurora-shape.json")).read_text())
        for key, state in [("polygons", "exploded"), ("intact_polygons", "intact")]:
            self.assertTrue(d[key])
            self.assertTrue(all(len(r) >= 4 and r[0] == r[-1] for r in d[key]))
            self.assertTrue(
                all(math.isfinite(x) and math.isfinite(z) for r in d[key] for x, z in r)
            )
            models = d["provenance"]["states"][state]["models"]
            self.assertTrue(
                all(
                    any(t["name"] == "Aurora" for t in m["transform_chain"])
                    for m in models
                )
            )
        self.assertGreater(
            d["provenance"]["states"]["intact"]["geometry"]["projected_area_m2"],
            d["provenance"]["states"]["exploded"]["geometry"]["projected_area_m2"],
        )


if __name__ == "__main__":
    unittest.main()
