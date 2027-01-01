import json
import struct
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

import numpy as np

import extract_save_floorplans as m


def write_view(root, objects, physics=None):
    """objects: list of (ident, name, kind, document-or-text)."""
    rows = []
    for ident, name, kind, document in objects:
        path = root / f"{ident}.txt"
        path.write_text(
            document if isinstance(document, str) else json.dumps(document),
            encoding="utf-8",
        )
        rows.append([ident, name, kind, "test.bundle", str(path)])
    (root / "asset-index.json").write_text(json.dumps(rows), encoding="utf-8")
    (root / "primary-source").write_text("test.bundle", encoding="utf-8")
    if physics is not None:
        (root / "physics-state.json").write_text(
            json.dumps(physics), encoding="utf-8"
        )
    return m.View(root, {})


def game_object(name, active=True):
    return {"m_Name": name, "m_IsActive": active}


def transform(go, parent=0, position=(0, 0, 0), children=()):
    return {
        "m_GameObject": {"m_FileID": 0, "m_PathID": go},
        "m_Father": {"m_FileID": 0, "m_PathID": parent},
        "m_LocalPosition": dict(zip("XYZ", position)),
        "m_LocalRotation": {"X": 0, "Y": 0, "Z": 0, "W": 1},
        "m_LocalScale": {"X": 1, "Y": 1, "Z": 1},
        "m_Children": [
            {"m_FileID": 0, "m_PathID": child} for child in children
        ],
    }


def component(go, body):
    return (
        "MonoBehaviour Base\n"
        "\tPPtr<GameObject> m_GameObject\n"
        "\t\tint m_FileID = 0\n"
        f"\t\tSInt64 m_PathID = {go}\n"
        + body
    )


def bare_extractor():
    extractor = object.__new__(m.Extractor)
    extractor.gaps = []
    extractor.ping_prefabs = {}
    extractor.ping_components = {}
    extractor.ping_enum = {
        "None": 0, "Lifepod": 1, "Seamoth": 2, "Cyclops": 3,
        "Exosuit": 4, "Rocket": 5, "Beacon": 6, "Signal": 7,
        "MapRoomCamera": 8, "Sunbeam": 9, "Base": 10, "ControlRoom": 20,
    }
    extractor.ping_by_value = {v: k for k, v in extractor.ping_enum.items()}
    extractor.room_enum = {
        "Helm": 0, "BuildRoom": 1, "SeamothRoom": 2, "EngineRoom": 3,
        "LowerEngineRoom": 4, "LowerSeamothRoom": 5, "LowerStorageRoom": 6,
    }
    extractor.room_by_value = {v: k for k, v in extractor.room_enum.items()}
    extractor.tech_enum = {"ExosuitClawArmModule": 2118}
    extractor.tech_by_value = {2118: "ExosuitClawArmModule"}
    return extractor


class SaveFloorplanTests(unittest.TestCase):
    def test_ping_origin_is_in_ping_object_space(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            view = write_view(root, [
                (1, "Beacon", "GameObject", game_object("Beacon")),
                (2, "Ping", "GameObject", game_object("Ping")),
                (3, "Origin", "GameObject", game_object("Origin")),
                (11, "", "Transform", transform(1, children=(12, 13))),
                (12, "", "Transform", transform(2, parent=11, position=(10, 0, 0))),
                (13, "", "Transform", transform(3, parent=11, position=(10, 2, 3))),
                (21, "Beacon", "MonoBehaviour", component(1, "")),
                (22, "PingInstance", "MonoBehaviour", component(2, (
                    "\tSInt32 pingType = 6\n"
                    "\tPPtr<Transform> origin\n"
                    "\t\tint m_FileID = 0\n"
                    "\t\tSInt64 m_PathID = 13\n"
                    "\tbool displayPingInManager = False\n"
                ))),
                (23, "PrefabIdentifier", "MonoBehaviour", component(
                    1, '\tstring classId = "beacon-class"\n'
                )),
            ])
            extractor = bare_extractor()
            pings = extractor.collect_pings(view, ("test.bundle", 1), "beacon-class")
            self.assertEqual(len(pings), 1)
            self.assertEqual(pings[0]["origin"], [0.0, 2.0, 3.0])
            self.assertEqual(pings[0]["node_path"], "Ping")
            self.assertFalse(pings[0]["display_in_manager"])
            self.assertTrue(pings[0]["default_visible"])
            self.assertEqual(pings[0]["default_color_index"], 0)
            extractor.register_pings(pings, "Beacon")
            self.assertIn("beacon-class", extractor.ping_prefabs)
            self.assertIn("Beacon", extractor.ping_components)
            self.assertNotIn("_owner_component", extractor.ping_prefabs["beacon-class"])

    def test_stripped_records_and_rect_transform_hierarchy(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            view = write_view(root, [
                (1, "Root", "GameObject", game_object("Root")),
                (2, "Panel", "GameObject", game_object("Panel")),
                (11, "", "Transform", transform(1, children=(12, 99))),
                (12, "", "RectTransform", transform(
                    2, parent=11, position=(1, 2, 3))),
                # Stripped/external dependency records: no owner pointer.
                (99, "", "Transform", {"m_PathID": 99, "type": "Transform"}),
                (98, "", "BoxCollider", {"m_PathID": 98, "type": "BoxCollider"}),
                (97, "", "BoxCollider", {
                    "m_GameObject": {"m_FileID": 0, "m_PathID": 2},
                    "m_Center": {"X": 0, "Y": 0, "Z": 0},
                    "m_Size": {"X": 1, "Y": 1, "Z": 1},
                    "m_IsTrigger": True,
                }),
            ])
            root_go = ("test.bundle", 1)
            panel_go = ("test.bundle", 2)
            self.assertEqual(set(view.descendants(root_go)), {root_go, panel_go})
            self.assertEqual(view.parent_go(panel_go), root_go)
            self.assertEqual(
                view.transform_go(
                    {"source": "test.bundle"},
                    {"file_id": 0, "path_id": 12},
                ),
                panel_go,
            )
            self.assertEqual(len(view.colliders_by_go[panel_go]), 1)
            extractor = bare_extractor()
            with self.assertRaisesRegex(ValueError, "Missing Transform for Missing root"):
                extractor.geometry(view, ("test.bundle", 404), "Missing")

    def test_model_triangles_passes_root_override_path_id_first(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            view = write_view(root, [
                (1, "Seamoth", "GameObject", game_object("Seamoth")),
                (11, "", "Transform", transform(1)),
            ])
            extractor = bare_extractor()
            extractor.work = root / "work"
            captured = {}
            original = m.build_model
            def fake_build_model(folder, meshes, tech, numeric, output,
                                 links=None, root_override=None):
                captured["root_override"] = root_override
                output.write_bytes(
                    b"ATLAS3D1" + struct.pack("<II", 3, 3) + b"\0" * 24
                    + struct.pack("<18f", *([0.0] * 18))
                    + struct.pack("<3I", 0, 1, 2)
                )
                return True
            m.build_model = fake_build_model
            try:
                triangles = extractor.model_triangles(
                    view, ("test.bundle", 1), "Seamoth"
                )
            finally:
                m.build_model = original
            self.assertEqual(captured["root_override"], (1, "test.bundle"))
            self.assertEqual(triangles.shape, (1, 3, 3))

    def test_root_selection_requires_exactly_one_class_id(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            view = write_view(root, [
                (1, "A", "GameObject", game_object("A")),
                (2, "B", "GameObject", game_object("B")),
                (11, "", "Transform", transform(1)),
                (12, "", "Transform", transform(2)),
                (21, "PrefabIdentifier", "MonoBehaviour", component(
                    1, '\tstring classId = "same"\n')),
                (22, "PrefabIdentifier", "MonoBehaviour", component(
                    2, '\tstring classId = "same"\n')),
            ])
            extractor = bare_extractor()
            with self.assertRaisesRegex(ValueError, "found 2"):
                extractor.root_by_class_id(view, "same", "Seamoth")
            with self.assertRaisesRegex(ValueError, "found 0"):
                extractor.root_by_class_id(view, "missing", "Seamoth")

    def test_tech_prefab_ambiguity_fails(self):
        extractor = bare_extractor()
        extractor.prefab_by_tech = {
            "Seamoth": [
                {"id": "a", "prefab": "A/Seamoth.prefab"},
                {"id": "b", "prefab": "B/Seamoth.prefab"},
            ]
        }
        def fail_load(record, tech):
            raise ValueError("no root")
        extractor.load_record = fail_load
        with self.assertRaisesRegex(
            ValueError, "Expected one Seamoth prefab.*A/Seamoth.prefab.*B/Seamoth.prefab"
        ):
            extractor.load_tech("Seamoth")

    def test_polygon_union_holes_and_deck_clip(self):
        # Two triangles forming a square with a triangular hole is
        # awkward; use a flat ring of four quads around a centre hole.
        triangles = []
        def quad(x0, z0, x1, z1, y=0.0):
            triangles.append([[x0, y, z0], [x1, y, z0], [x1, y, z1]])
            triangles.append([[x0, y, z0], [x1, y, z1], [x0, y, z1]])
        quad(-2, -2, 2, -1)
        quad(-2, 1, 2, 2)
        quad(-2, -1, -1, 1)
        quad(1, -1, 2, 1)
        polygons, holes = m.polygons_from_triangles(np.asarray(triangles, float))
        self.assertEqual(len(polygons), 1)
        self.assertEqual(len(holes), 1)
        clipped = m.clip_triangles_y(
            np.asarray([[[-1, -1, -1], [1, -1, -1], [0, 3, 1]]], float),
            0.0, 1.0,
        )
        self.assertTrue(len(clipped))
        self.assertTrue((clipped[:, :, 1] >= -1e-9).all())
        self.assertTrue((clipped[:, :, 1] <= 1 + 1e-9).all())

    def test_cyclops_decks_come_from_room_trigger_bounds(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            physics = {}
            objects = [
                (1, "Cyclops", "GameObject", game_object("Cyclops")),
                (11, "", "Transform", transform(1, children=(12, 13))),
            ]
            for go, transform_id, room, y in (
                (2, 12, 0, 3.0),
                (3, 13, 6, -3.0),
            ):
                objects.append((go, f"Room{room}", "GameObject",
                                game_object(f"Room{room}")))
                objects.append((transform_id, "", "Transform",
                                transform(go, parent=11, position=(0, y, 0))))
                objects.append((20 + go, "RoomLinks", "MonoBehaviour",
                                component(go, f"\tSInt32 room = {room}\n")))
                # Real Cyclops layout: trigger BoxCollider on the
                # RoomLinks node itself, dumped by AssetStudio as a
                # stub; native fields arrive via physics state.
                objects.append((30 + go, "", "BoxCollider", {
                    "m_PathID": 30 + go, "type": "BoxCollider",
                    "classID": 65, "byteSize": 52,
                }))
                physics[str(30 + go)] = {
                    "kind": "BoxCollider", "supported": True,
                    "game_object": str(go), "trigger": True,
                    "enabled": True, "center": [0, 0, 0],
                    "size": [4, 2, 8],
                }
            view = write_view(
                root, objects, physics={"test.bundle": physics}
            )
            triangles = np.asarray([
                [[-2, -4, -4], [2, -4, -4], [2, 4, 4]],
                [[-2, -4, -4], [2, 4, 4], [-2, 4, 4]],
            ], float)
            extractor = bare_extractor()
            decks = extractor.decks(
                view, ("test.bundle", 1), triangles, [], cyclops=True
            )
            self.assertEqual([deck["level"] for deck in decks], [0, 1])
            self.assertEqual(decks[0]["name"], "LowerStorageRoom")
            self.assertEqual(decks[0]["y_range"], [-4.0, -2.0])
            self.assertEqual(decks[1]["name"], "Helm")
            self.assertEqual(decks[1]["y_range"], [2.0, 4.0])
            self.assertTrue(all(deck["polygons"] for deck in decks))

    def test_load_tech_disambiguates_same_stem_prefabs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            views = {}
            for label, component_name in (
                ("ping", "PingInstance"), ("signal", "Signal"),
            ):
                folder = root / label
                folder.mkdir()
                views[label] = write_view(folder, [
                    (1, "Root", "GameObject", game_object("Root")),
                    (11, "", "Transform", transform(1)),
                    (21, component_name, "MonoBehaviour", component(1, "")),
                ])
            extractor = bare_extractor()
            extractor.prefab_by_tech = {"Signal": [
                {"id": "a", "prefab": "Assets/SignalPing/signal.prefab"},
                {"id": "b", "prefab": "Assets/WorldEntities/signal.prefab"},
            ]}
            extractor.load_record = lambda record, tech: (
                views["ping" if record["id"] == "a" else "signal"],
                ("test.bundle", 1),
            )
            record, _view, _root = extractor.load_tech("Signal")
            self.assertEqual(record["id"], "b")
            # Two qualifying candidates fail naming both paths.
            extractor.load_record = lambda record, tech: (
                views["signal"], ("test.bundle", 1)
            )
            with self.assertRaisesRegex(
                ValueError, "2 qualified.*signal.prefab.*signal.prefab"
            ):
                extractor.load_tech("Signal")

    def test_external_pointer_resolves_outside_view(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            view = write_view(folder, [
                (1, "Tracker", "GameObject", game_object("Tracker")),
                (11, "", "Transform", transform(1)),
            ])
            view.refs = {"test.bundle": ["signalping.bundle"]}
            component = {"source": "test.bundle"}
            pointer = {"file_id": 1, "path_id": 42}
            self.assertEqual(
                view.resolve_pointer(component, pointer),
                ("signalping.bundle", 42),
            )
            self.assertIsNone(view.resolve_pointer(
                component, {"file_id": 2, "path_id": 42}
            ))

    def test_exosuit_arm_right_side_is_mirrored(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            view = write_view(root, [
                (1, "Exosuit", "GameObject", game_object("Exosuit")),
                (2, "LeftAttach", "GameObject", game_object("LeftAttach")),
                (3, "RightAttach", "GameObject", game_object("RightAttach")),
                (11, "", "Transform", transform(1, children=(12, 13))),
                (12, "", "Transform", transform(2, parent=11, position=(-1, 0, 0))),
                (13, "", "Transform", transform(3, parent=11, position=(1, 0, 0))),
                (21, "Exosuit", "MonoBehaviour", component(1, (
                    "\tPPtr<Transform> leftArmAttach\n"
                    "\t\tint m_FileID = 0\n"
                    "\t\tSInt64 m_PathID = 12\n"
                    "\tPPtr<Transform> rightArmAttach\n"
                    "\t\tint m_FileID = 0\n"
                    "\t\tSInt64 m_PathID = 13\n"
                    "\tExosuitArmPrefab[] armPrefabs\n"
                    "\t\tArray Array\n"
                    "\t\tint size = 1\n"
                    "\t\t[0]\n"
                    "\t\t\tSInt32 techType = 2118\n"
                    "\t\t\tPPtr<GameObject> prefab\n"
                    "\t\t\t\tint m_FileID = 1\n"
                    "\t\t\t\tSInt64 m_PathID = 99\n"
                ))),
            ])
            extractor = bare_extractor()
            extractor.load_pointer = lambda *args: (view, ("test.bundle", 1))
            extractor.geometry = lambda *args, **kwargs: {
                "triangles": np.asarray([
                    [[0, 0, 0], [2, 0, 0], [2, 0, 1]],
                    [[0, 0, 0], [2, 0, 1], [0, 0, 1]],
                ], float),
                "interior": [], "pings": [],
            }
            arms = extractor.exosuit_arms(view, ("test.bundle", 1))
            claw = arms["ExosuitClawArmModule"]
            self.assertEqual(claw["left"]["position"], [-1.0, 0.0, 0.0])
            self.assertEqual(claw["right"]["position"], [1.0, 0.0, 0.0])
            left_x = [point[0] for point in claw["left"]["polygons"][0]]
            right_x = [point[0] for point in claw["right"]["polygons"][0]]
            self.assertEqual(max(left_x), 2.0)
            self.assertEqual(min(right_x), -2.0)

    def test_localisation_required_and_optional_keys(self):
        with tempfile.TemporaryDirectory() as tmp:
            language = Path(tmp) / "English.json"
            values = {
                "Ping" + name: name
                for name in bare_extractor().ping_enum if name != "None"
            }
            values.update({
                "Signal_DegasiJellyBase": "Degasi Habitat (Jellyshroom Cave)",
                "Signal_Lifepod7": "Lifepod 7",
                "Unrelated": "nope",
                "SeamothDefaultName": "Seamoth",
                "ExosuitDefaultName": "Prawn Suit",
                "MapRoomCameraInfo": "Camera {0}",
                "SunbeamRendezvousLocation": "Sunbeam",
            })
            for optional in ("PingBase", "PingSunbeam", "PingControlRoom"):
                del values[optional]
            language.write_text(json.dumps(values), encoding="utf-8")
            extractor = bare_extractor()
            extractor.args = SimpleNamespace(language=language)
            result = extractor.localisation()
            self.assertEqual(result["PingBeacon"], "Beacon")
            self.assertEqual(
                result["Signal_DegasiJellyBase"],
                "Degasi Habitat (Jellyshroom Cave)",
            )
            self.assertEqual(result["Signal_Lifepod7"], "Lifepod 7")
            self.assertNotIn("Unrelated", result)
            self.assertNotIn("BeaconDefaultPrefix", result)
            self.assertNotIn("PingBase", result)
            self.assertTrue(
                any("PingBase" in gap for gap in extractor.gaps),
                extractor.gaps,
            )
            del values["PingBeacon"]
            language.write_text(json.dumps(values), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "PingBeacon"):
                extractor.localisation()

    def test_cyclops_locker_entry_tech_from_component(self):
        # Built-in lockers have no TechTag; their authored
        # interior entries carry the CyclopsLocker identity so
        # Inspect can list empty lockers a save never serializes.
        extractor = bare_extractor()
        view = SimpleNamespace(components_by_go={
            7: [{"name": "CyclopsLocker"}, {"name": "StorageContainer"}],
            8: [{"name": "StorageContainer"}],
        })
        self.assertEqual(extractor.candidate_tech(view, 7), "CyclopsLocker")
        self.assertIsNone(extractor.candidate_tech(view, 8))

    def test_component_parsers(self):
        item = {"text": (
            "\tVector3 rendevouzLocation\n"
            "\t\tfloat x = 1.5\n\t\tfloat y = -2\n\t\tfloat z = 3\n"
            "\tAddressablesPrefabSpawn[] moduleSpawners\n"
            "\t\tArray Array\n\t\tint size = 1\n\t\t[0]\n"
            "\t\t\tPPtr<AddressablesPrefabSpawn> data\n"
            "\t\t\t\tint m_FileID = 0\n"
            "\t\t\t\tSInt64 m_PathID = 44\n"
            "\tAssetReferenceGameObject prefab\n"
            "\t\tstring m_AssetGUID = \"abc\"\n"
            "\t\tstring m_SubObjectName = \"\"\n"
        ), "json": None}
        self.assertEqual(
            m.component_vector(item, "rendevouzLocation"), [1.5, -2.0, 3.0]
        )
        self.assertEqual(
            m.component_pointer_array(item, "moduleSpawners"),
            [{"file_id": 0, "path_id": 44}],
        )
        self.assertEqual(
            m.component_asset_reference(item, "prefab"),
            {"guid": "abc", "sub_object": None},
        )


if __name__ == "__main__":
    unittest.main()
