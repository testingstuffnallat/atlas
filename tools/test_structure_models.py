"""Placement composition and authored facility selection regressions."""

import tempfile, unittest
from pathlib import Path
import numpy as np
from extract_structure_models import facility, instance_matrix, group_placements


class StructureModelsTests(unittest.TestCase):
    def test_facilities_exclude_unrelated_objects(self):
        self.assertEqual(
            facility(
                "WorldEntities/Environment/AbandonedBases/AbandonedBaseFloatingIsland1.prefab"
            )[1],
            "degasi",
        )
        self.assertEqual(
            facility("WorldEntities/Doodads/Precursor/Precursor_gun.prefab")[1], "alien"
        )
        self.assertEqual(
            facility(
                "WorldEntities/Environment/Precursor/LavaCastleBase/Precursor_LavaCastleBase.prefab"
            )[0],
            "alien-thermal",
        )
        self.assertIsNone(facility("WorldEntities/Creatures/Precursor_Droid.prefab"))
        self.assertIsNone(
            facility(
                "WorldEntities/Environment/AbandonedBases/AbandonedBase PDA/JellyPDAExterior.prefab"
            )
        )

    def test_containment_architecture_outside_prison_subfolder_is_included(self):
        for stem in [
            "Precursor_Prison_Interior_Aquarium_Floor",
            "Precursor_Prison_Interior_Antechamber",
            "Precursor_prison_exterior_box_01",
            "Precursor_Pipes_Aquarium02",
        ]:
            self.assertEqual(
                facility("WorldEntities/Doodads/Precursor/" + stem + ".prefab")[0],
                "alien-prison",
            )

    def test_lod_paths_keep_best_available_variant(self):
        from extract_encyclopedia_prefabs import lod_identity

        transforms = {
            1: {"m_GameObject": {"m_PathID": 11}},
            2: {"m_GameObject": {"m_PathID": 12}},
        }
        parents = {1: 0, 2: 0}
        names = {11: "wall_LOD3", 12: "wall"}
        self.assertEqual(lod_identity(1, transforms, names, parents, 0), (("wall",), 3))
        self.assertEqual(lod_identity(2, transforms, names, parents, 0), (("wall",), 0))

    def test_instance_basis_retains_parent_rotation_and_scale(self):
        # Same affine contract as the validated protobuf tree reader.
        class World:
            @staticmethod
            def point(obj, p, objects):
                return [10 - 2 * p[2], 20 + 3 * p[1], 30 + 4 * p[0]]

        m = instance_matrix({}, {}, World)
        np.testing.assert_allclose(m @ np.array([1, 2, 3, 1]), [4, 26, 34, 1])

    def test_reused_hallway_is_grouped_by_world_site_not_filename(self):
        targets = {
            "gun": {"prefab": "WorldEntities/Doodads/Precursor/Precursor_gun.prefab"},
            "lab": {
                "prefab": "WorldEntities/Environment/Precursor/LostRiverBase/Lab.prefab"
            },
            "room": {
                "prefab": "WorldEntities/Doodads/Precursor/TempGun_Interiors/Hallway.prefab"
            },
        }

        def placed(cid, p):
            m = np.eye(4)
            m[:3, 3] = p
            return dict(cid=cid, matrix=m)

        groups = group_placements(
            [
                placed("gun", [1000, 0, 0]),
                placed("lab", [0, -800, 0]),
                placed("room", [0, -800, 20]),
            ],
            targets,
        )
        rooms = {key[0]: [p["cid"] for p in values] for key, values in groups.items()}
        self.assertEqual(rooms["alien-gun"], ["gun"])
        self.assertIn("room", rooms["alien-research"])

    def test_projection_depth_is_shared_between_chunks(self):
        from extract_aurora_models import preview
        from PIL import Image

        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp)
            canvas = (
                np.zeros((4, 4, 4), dtype=np.uint8),
                np.full((4, 4), -np.inf, dtype=np.float32),
            )
            triangles = np.array([[0, 1, 2]], dtype=np.uint32)
            binding = lambda colour: dict(
                uv=[[0, 0]] * 3,
                materials=[dict(color=colour)],
                batches=[dict(start=0, count=3, material=0)],
            )
            points = np.array([[0, 2, 0], [2, 2, 0], [0, 2, 2]], dtype=np.float32)
            preview(
                points,
                triangles,
                binding([0, 1, 0, 1]),
                folder,
                folder / "p.png",
                [0, 0, 0, 2, 2, 2],
                canvas=canvas,
                finish=False,
            )
            points[:, 1] = 0
            preview(
                points,
                triangles,
                binding([1, 0, 0, 1]),
                folder,
                folder / "p.png",
                [0, 0, 0, 2, 2, 2],
                canvas=canvas,
            )
            self.assertFalse(
                np.any(np.asarray(Image.open(folder / "p.png"))[:, :, 0] == 255)
            )


if __name__ == "__main__":
    unittest.main()
