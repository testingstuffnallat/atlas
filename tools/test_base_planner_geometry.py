"""Synthetic regressions for visible planner surfaces and underwater variants."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from extract_base_planner import (
    planner_surface,
    underwater_models,
    cell_face_records,
    append_wall_geometry,
    cell_geometry_prefabs,
)


class PlannerGeometryTests(unittest.TestCase):
    def test_new_cell_faces_follow_game_enum_instead_of_original_ordinals(self):
        source = """enum CellType : byte { Empty, ControlRoom = 2 }
        FaceDef[][] faceDefs = new FaceDef[3][] { null, new FaceDef[0], new FaceDef[3] {
            new FaceDef(0, 0, 1, Direction.West, FaceType.Solid),
            new FaceDef(2, 0, 1, Direction.East, FaceType.Solid),
            new FaceDef(1, 0, 1, Direction.Below, FaceType.ControlRoomModule) } };"""
        faces = cell_face_records(source, "ControlRoom", [5, 3.5, 5])
        self.assertEqual(len(faces), 2)
        self.assertEqual(faces[0]["position"], [0, 0, 5])
        self.assertEqual(faces[1]["normal"], [1, 0, 0])
        self.assertEqual(cell_face_records(source, "Missing", [5, 3.5, 5]), [])

    def test_control_room_module_geometry_does_not_shift_wall_slots(self):
        # Below Zero Control Room geometry is body, west/east covers,
        # then module geometry. The trailing module must not make the
        # east cover slot 0 or the module itself slot 1.
        geometry = [("ControlRoom", [5, 0, 5], 0)]
        wall_start = append_wall_geometry(
            geometry,
            [
                ("ControlRoomCoverSide", [0, 0, 5], 180),
                ("ControlRoomCoverSide", [10, 0, 5], 0),
            ],
        )
        geometry.append(("ControlRoomModuleGeometry", [5, 0, 5], 0))
        self.assertEqual(wall_start, 1)
        self.assertEqual(
            [geometry[wall_start + slot][1] for slot in range(2)],
            [[0, 0, 5], [10, 0, 5]],
        )
        self.assertEqual(geometry[-1][0], "ControlRoomModuleGeometry")

    def test_scanner_console_prefab_is_cell_geometry_not_ghost(self):
        # BuildMapRoomGeometry spawns the MapRoom shell piece and
        # separately instantiates the MapRoomFunctionality prefab
        # (the interior console) at the same transform; assembling
        # only generator pieces leaves the scanner room hollow.
        # The ghost cell prefab is loaded the same way but
        # instantiated outside Build*Geometry, so it stays out.
        source = """
        private static GameObject mapRoomFunctionalityPrefab;
        private static Transform cellPrefab;
        private IEnumerator LoadAsync()
        {
            mapRoomFunctionalityPrefabRequest = AddressablesUtility.LoadAsync<GameObject>("Submarine/Build/MapRoomFunctionality.prefab");
            yield return mapRoomFunctionalityPrefabRequest;
            mapRoomFunctionalityPrefab = mapRoomFunctionalityPrefabRequest.Result;
            cellLoadRequest = AddressablesUtility.LoadAsync<GameObject>("Base/Ghosts/BaseCell.prefab");
            yield return cellLoadRequest;
            cellPrefab = cellLoadRequest.Result.transform;
        }
        private void BuildMapRoomGeometry(Int3 cell, int index, CellType cellType)
        {
            Transform transform = SpawnPiece(Piece.MapRoom, cell, position, rotation);
            if (!isGhost)
            {
                GameObject gameObject = UWE.Utils.InstantiateWrap(mapRoomFunctionalityPrefab);
                gameObject.transform.SetPositionAndRotation(transform.position, transform.rotation);
            }
        }
        private void BuildRoomGeometry(Int3 cell)
        {
            SpawnPiece(Piece.Room, cell, position, rotation);
        }
        private Transform MakeGhost(Int3 cell)
        {
            return UnityEngine.Object.Instantiate(cellPrefab, position, rotation);
        }
        """
        self.assertEqual(
            cell_geometry_prefabs(source),
            {"MapRoom": ["Submarine/Build/MapRoomFunctionality.prefab"]},
        )

    def test_flood_and_water_mask_volumes_are_not_base_surfaces(self):
        for name, shader in [
            ("x_BaseWaterFog_BaseRoom", "FX/WBOIT-BaseCylinderFogVolume"),
            ("WaterPlaneBaseRoomObs", "FX/WBOIT-WaterPlane"),
            ("WaterPlaneBase", ""),
            ("WaterPlaneBaseCorridor", ""),
            ("GlassExteriorWaterFix", "UWE/GlassExteriorWaterFix"),
            ("UnderFloodSpray", ""),
        ]:
            with self.subTest(name=name):
                self.assertFalse(
                    planner_surface({"m_Name": name, "m_Shader": {"Name": shader}})
                )
        # FX x_ prefix generally, material or renderer GameObject.
        self.assertFalse(planner_surface({"m_Name": "x_glow"}))
        self.assertFalse(
            planner_surface({"m_Name": "Hull"}, go_name="x_glow")
        )
        self.assertTrue(
            planner_surface({"m_Name": "Hull"}, go_name="Fabricator")
        )
        self.assertTrue(planner_surface({"m_Name":"Water_Filtration_Machine_glass"}))
        self.assertTrue(
            planner_surface(
                {"m_Name": "BaseGlass", "m_Shader": {"Name": "UWE/MarmosetUBER"}}
            )
        )

    def test_surface_model_uses_serialized_wet_branch_references(self):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            dump = folder / "surface.txt"
            dump.write_text(
                "PPtr<GameObject> aboveWaterModel\n\tint m_FileID = 0\n\tSInt64 m_PathID = 10\nPPtr<GameObject> underWaterModel\n\tint m_FileID = 0\n\tSInt64 m_PathID = 20\n"
            )
            with patch(
                "extract_base_planner.index",
                return_value=[(1, "BaseSurfaceModel", "MonoBehaviour", "source", dump)],
            ):
                self.assertEqual(
                    underwater_models(folder, "source"), {"10": False, "20": True}
                )
                self.assertEqual(underwater_models(folder, "other"), {})


if __name__ == "__main__":
    unittest.main()


class GeneratorRootTests(unittest.TestCase):
    def test_same_name_nested_model_does_not_replace_real_generator_root(self):
        import tempfile
        from extract_base_planner import generator_roots

        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary)
            rows = []
            for ident, parent in [(1, 10), (2, 20), (3, 0)]:
                path = folder / f"{ident}.json"
                path.write_text(
                    json.dumps({"m_Transform": {"m_Father": {"m_PathID": parent}}}),
                    encoding="utf-8",
                )
                rows.append(
                    [ident, "BaseControlRoom", "GameObject", "source", str(path)]
                )
            (folder / "asset-index.json").write_text(json.dumps(rows), encoding="utf-8")
            self.assertEqual(
                generator_roots(folder, "BaseControlRoom", "source"), [(3, "source")]
            )
