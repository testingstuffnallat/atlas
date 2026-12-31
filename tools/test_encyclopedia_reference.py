"""Reference joins, controller/actor semantics, and static models without game assets."""

from pathlib import Path
import base64, json, struct, sys, tempfile, unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from extract_encyclopedia_details import (
    component_rows,
    evaluate,
    event_acquisition_description,
    build as build_details,
)
from warper_info import update_warper_info
from extract_encyclopedia_prefabs import (
    build_model,
    dependency_index,
    prefab_dependencies,
    stage_bundle,
    read_components,
)


class ReferenceTests(unittest.TestCase):
    def test_event_acquisition_keeps_compound_conditions(self):
        event = {
            "title": "Synthetic entry",
            "trigger": "Serialized story condition:",
            "conditions": [
                "All prerequisite story goals completed: One, Two. "
                "Then schedule after 10 game-time seconds."
            ],
        }
        self.assertEqual(
            event_acquisition_description(event),
            "Serialized story condition: All prerequisite story goals "
            "completed: One, Two. Then schedule after 10 game-time seconds.",
        )

    def test_details_join_log_data_box_and_structured_unlock_routes(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            (root / "encyclopedia.json").write_text(json.dumps({"entries": [
                {"id": "SyntheticLog", "title": "Log", "category": [], "body": "x"},
                {"id": "Suit", "title": "Suit", "category": [], "body": "x"},
            ]}))
            (root / "pda.txt").write_text(
                "List`1 encyclopedia\n\t\tint size = 2\n"
                "\t\t\t[0]\n\t\t\t\tstring key = \"SyntheticLog\"\n\t\t\t\tstring path = \"Logs\"\n\t\t\t\tSInt32 kind = 0\n\t\t\t\tbool unlocked = False\n\t\t\t\tPPtr<Texture2D> image\n\t\t\t\t\tint m_FileID = 0\n\t\t\t\t\tSInt64 m_PathID = 0\n"
                "\t\t\t[1]\n\t\t\t\tstring key = \"Suit\"\n\t\t\t\tstring path = \"Blueprints\"\n\t\t\t\tSInt32 kind = 0\n\t\t\t\tbool unlocked = True\n\t\t\t\tPPtr<Texture2D> image\n\t\t\t\t\tint m_FileID = 0\n\t\t\t\t\tSInt64 m_PathID = 0\n"
                "\tList`1 scanner\n\t\tint size = 2\n"
                "\t\t\t[0]\n\t\t\t\tSInt32 key = 7\n\t\t\t\tbool locked = True\n\t\t\t\tSInt32 totalFragments = 3\n\t\t\t\tbool destroyAfterScan = False\n\t\t\t\tstring encyclopedia = \"Suit\"\n\t\t\t\tSInt32 blueprint = 7\n\t\t\t\tfloat scanTime = 2\n\t\t\t\tbool isFragment = False\n"
                "\t\t\t[1]\n\t\t\t\tSInt32 key = 7\n\t\t\t\tSInt32 totalFragments = 1\n\t\t\t\tstring encyclopedia = \"SyntheticLog\"\n\t\t\t\tSInt32 blueprint = 7\n\t\t\t\tfloat scanTime = 9\n\t\t\t\tbool isFragment = True\n"
                "\tList`1 analysisTech\n\t\tint size = 1\n"
                "\t\t\t[0]\n\t\t\t\tSInt32 techType = 7\n"
                "\t\t\t\tList`1 unlockTechTypes\n\t\t\t\t\tint size = 0\n"
                "\t\t\t\tStoryGoal[] storyGoals\n\t\t\t\t\t[0]\n\t\t\t\t\tStoryGoal data\n"
                "\t\t\t\t\t\tstring key = \"SyntheticLog\"\n\t\t\t\t\t\tSInt32 goalType = 2\n\t\t\t\t\t\tfloat delay = 5\n"
            )
            (root / "TechType.cs").write_text("Suit = 7\nSuitAlias = 7\n")
            (root / "tech.json").write_text('{"entries": []}')
            (root / "events.json").write_text(json.dumps({"events": [
                {"id": "SyntheticLog", "title": "Log", "category": "Story Goals",
                 "conditions": ["Authored interaction"], "source": "prefab",
                 "effects": ["Add the PDA log entry SyntheticLog."]},
                {"id": "goal", "title": "Goal", "category": "Story Goals",
                 "conditions": [], "source": "table", "effects": [],
                 "blueprint_unlocks": [{"tech": "Suit", "mode": 0}]},
                {"id": "LogOnly", "title": "Log only", "category": "Story Goals",
                 "conditions": [], "source": "table",
                 "effects": ["Add the PDA log entry LogOnly."]},
                {"id": "MissingEntry", "title": "Missing", "category": "Story Goals",
                 "conditions": [], "source": "table",
                 "effects": ["Add encyclopedia entry MissingEntry."]},
            ]}))
            (root / "sites.json").write_text(json.dumps({"sites": [
                {"kind": "DataBox", "name": "Box", "properties": {"TechType": "Suit"}},
                {"kind": "PDA", "name": "PDA", "properties": {"Story log key": "SyntheticLog"}},
            ]}))
            doc = build_details(root / "encyclopedia.json", root / "pda.txt",
                                root / "TechType.cs", root / "tech.json", None,
                                root, events=root / "events.json",
                                overlay_sites=root / "sites.json")
            log_methods = [r["method"] for r in doc["entries"]["SyntheticLog"]["acquisition"]]
            suit_methods = [r["method"] for r in doc["entries"]["Suit"]["acquisition"]]
            self.assertIn("Authored PDA / Terminal", log_methods)
            self.assertIn("Data Box", suit_methods)
            self.assertIn("PDA Locked Blueprint", suit_methods)
            # Dead PDA unlocked flag: Suit is unlocked=True in the
            # dump, but no Default route may be published from it.
            self.assertNotIn("Default", suit_methods)
            # First scanner record wins: entry on first scan even
            # though the blueprint needs three, and the duplicate
            # record naming another entry publishes nothing.
            suit_scan = [r for r in doc["entries"]["Suit"]["acquisition"] if r["method"] == "Scanning"]
            self.assertEqual(len(suit_scan), 1)
            self.assertIn("entry on first scan, blueprint after 3 scans", suit_scan[0]["description"])
            self.assertNotIn("Scanning", log_methods)
            # Analysis story goals are an acquisition route.
            self.assertIn("Item Analysis", log_methods)
            coverage = doc["provenance"]["acquisition_coverage"]
            self.assertFalse(coverage["complete"])
            # A PDA log goal with no encyclopedia counterpart is
            # expected and must not read as a coverage gap; an
            # encyclopedia effect naming a missing entry must.
            self.assertEqual(coverage["pda_log_only_keys"], ["LogOnly"])
            self.assertEqual(coverage["unresolved_keys"], ["MissingEntry"])
            self.assertEqual(
                coverage["unresolved_sources"], {"MissingEntry": ["table"]}
            )
            self.assertEqual(coverage["encyclopedia_entries"], 2)
            self.assertEqual(coverage["encyclopedia_entries_with_route"], 2)
            self.assertEqual(coverage["no_route_entry_ids"], [])
            self.assertEqual(coverage["route_methods"]["Data Box"], 1)
            self.assertEqual(coverage["databox_techs"], ["Suit"])
            self.assertEqual(coverage["databox_sites_with_tech"], 1)
            self.assertEqual(coverage["pda_sites_with_key"], 1)
            self.assertEqual(
                coverage["overlay_site_kinds"], {"DataBox": 1, "PDA": 1}
            )

    def test_pointer_ids_are_not_statistics(self):
        rows = component_rows(
            "MonoBehaviour Base\n\tPPtr<GameObject> target\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 234\n\tfloat health = 40\n"
        )
        self.assertEqual(rows, [{"label": "Health", "value": "40"}])

    def test_curves_use_hermite_tangents(self):
        keys = [
            dict(time=0, value=10, inSlope=0, outSlope=0),
            dict(time=1, value=30, inSlope=0, outSlope=0),
        ]
        self.assertEqual(evaluate(keys, 0.5), 20)
        self.assertEqual(evaluate(keys, -1), 10)

    def test_spawner_uses_actor_health_not_a_placeholder(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            (root / "Warper.cs").write_text(
                "public const float kAttackInfectionThreshold = 0.4f;"
            )
            prefabs = {
                "by_tech": {
                    "Warper": {
                        "scalars": {
                            "LiveMixin": {"health": 123},
                            "ActorData": {"maxHealth": 123},
                        }
                    },
                    "WarperSpawner": {"scalars": {"WarperSpawner": {"warpPause": 9}}},
                }
            }
            info = {"by_tech": {}, "by_entity": {"spawner-id": {"Health": "incorrect"}}}
            result = update_warper_info(
                info,
                prefabs,
                {"types": [{"tech": "WarperSpawner", "id": "spawner-id"}]},
                root,
            )
            self.assertNotIn("Health", result["by_entity"]["spawner-id"])
            self.assertEqual(
                result["by_entity"]["spawner-id"]["Warper actor, LiveMixin, Health"],
                "123",
            )
            self.assertEqual(
                result["by_tech"]["WarperSpawner"]["Spawner, Warp pause"], "9"
            )

    def test_duplicate_catalog_entries_union_dependencies(self):
        ids = ["Assets/Example.prefab", "Assets/Example.prefab", "shared.bundle"]
        rows = [(0, 0, 0, 0, 0, 0, 0), (1, 0, 0, 0, 0, 0, 0), (2, 0, -1, 0, 0, 0, 0)]
        catalog = {
            "m_InternalIds": ids,
            "m_EntryDataString": base64.b64encode(
                struct.pack("<i", 3) + b"".join(struct.pack("<7i", *r) for r in rows)
            ).decode(),
            "m_BucketDataString": base64.b64encode(
                struct.pack("<4i", 1, 0, 1, 2)
            ).decode(),
        }
        prepared = dependency_index(catalog)
        self.assertEqual(
            prefab_dependencies(catalog, "Example.prefab", prepared), ["shared.bundle"]
        )
        with self.assertRaises(ValueError):
            prefab_dependencies(catalog, "Missing.prefab", prepared)

    def test_bundle_staging_preserves_source(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            source = root / "source"
            source.write_bytes(b"bundle")
            destination = root / "destination"
            stage_bundle(source, destination)
            stage_bundle(source, destination)
            self.assertEqual(destination.read_bytes(), b"bundle")
            destination.unlink()
            self.assertEqual(source.read_bytes(), b"bundle")


    def test_shared_batch_does_not_join_foreign_health_by_numeric_id(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            own = root / "own.txt"
            own.write_text(
                "MonoBehaviour Base\n\tPPtr<LiveMixinData> data\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 99\n\tfloat health = 12\n"
            )
            foreign = root / "foreign.txt"
            foreign.write_text("MonoBehaviour Base\n\tfloat maxHealth = 777\n")
            (root / "asset-index.json").write_text(
                json.dumps(
                    [
                        [1, "Synthetic", "GameObject", "CAB-owned", None],
                        [2, "LiveMixin", "MonoBehaviour", "CAB-owned", str(own)],
                        [
                            99,
                            "LiveMixinData",
                            "MonoBehaviour",
                            "CAB-foreign",
                            str(foreign),
                        ],
                    ]
                )
            )
            sections, values, _ = read_components(root, "Synthetic", 1)
            self.assertNotIn("LiveMixinData", values)
            self.assertEqual(values["LiveMixin"]["health"], 12)

    def test_authored_prefab_name_resolves_mature_plant_without_techtag(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            component = root / "component.txt"
            component.write_text(
                "MonoBehaviour Base\n\tfloat fruitSpawnInterval = 150\n"
            )
            (root / "asset-index.json").write_text(
                json.dumps(
                    [
                        [1, "authored_plant", "GameObject", "CAB-plant", None],
                        [2, "FruitPlant", "MonoBehaviour", "CAB-plant", str(component)],
                    ]
                )
            )
            # A single-source dump resolves even without the prefab
            # name: its components are that prefab's by construction.
            _, values, _ = read_components(
                root, "TreeType", 9, prefab_name="authored_plant"
            )
            self.assertEqual(values["FruitPlant"]["fruitSpawnInterval"], 150)

    def fixture(self, root):
        dump = root / "dump"
        meshes = root / "meshes"
        dump.mkdir()
        meshes.mkdir()
        records = [
            (1, "Synthetic", "GameObject", {"m_Name": "Synthetic"}),
            (
                2,
                "Transform",
                "Transform",
                {
                    "m_GameObject": {"m_PathID": 1},
                    "m_Father": {"m_PathID": 0},
                    "m_LocalPosition": {"X": 0, "Y": 0, "Z": 0},
                    "m_LocalRotation": {"X": 0, "Y": 0, "Z": 0, "W": 1},
                    "m_LocalScale": {"X": 1, "Y": 1, "Z": 1},
                },
            ),
            (
                3,
                "MeshFilter",
                "MeshFilter",
                {
                    "m_GameObject": {"m_PathID": 1},
                    "m_Mesh": {"m_FileID": 0, "m_PathID": 4},
                },
            ),
            (4, "Geometry", "Mesh", {}),
        ]
        rows = []
        for ident, name, kind, doc in records:
            (dump / f"{ident}.txt").write_text(json.dumps(doc))
            rows.append(
                f"<Asset><Name>{name}</Name><Type>{kind}</Type><PathID>{ident}</PathID><Source>owned</Source></Asset>"
            )
        (dump / "assets.xml").write_text("<Assets>" + "".join(rows) + "</Assets>")
        (meshes / "4.obj").write_text("v 0 0 0\nv -1 0 0\nv 0 0 1\nf 1 2 3\n")
        return dump, meshes

    def test_model_resolves_native_root_without_techtag(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            dump, meshes = self.fixture(root)
            out = root / "model.bin"
            self.assertTrue(build_model(dump, meshes, "Synthetic", 99, out))
            raw = out.read_bytes()
            self.assertEqual(raw[:8], b"ATLAS3D1")
            self.assertEqual(struct.unpack_from("<II", raw, 8), (3, 3))
            self.assertEqual(struct.unpack_from("<6f", raw, 16), (0, 0, 0, 1, 0, 1))

    def test_uv_winding_matches_geometry_without_modifying_it(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            dump, meshes = self.fixture(root)
            out = root / "model.bin"
            (meshes / "4.obj").write_text(
                "v 0 0 0\nv -1 0 0\nv 0 0 1\nvt 0 0\nvt 1 0\nvt 0 1\nf 1/1 2/2 3/3\n"
            )
            build_model(dump, meshes, "Synthetic", 99, out)
            before = out.read_bytes()
            appearance = {}
            build_model(dump, meshes, "Synthetic", 99, out, appearance=appearance)
            self.assertEqual(out.read_bytes(), before)
            self.assertEqual(appearance["uv"], [[0, 0], [0, 1], [1, 0]])
            self.assertEqual(
                appearance["batches"], [{"start": 0, "count": 3, "material": 0}]
            )

    def test_root_override_fast_path_matches_scalar_geometry(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            dump, meshes = self.fixture(root)
            # Add a renderer with two materials; the second is a fog
            # volume, so its submesh group must be dropped entirely.
            (dump / "5.txt").write_text(
                json.dumps(
                    {
                        "m_GameObject": {"m_PathID": 1},
                        "m_Materials": [
                            {"m_FileID": 0, "m_PathID": 6},
                            {"m_FileID": 0, "m_PathID": 7},
                        ],
                    }
                )
            )
            (dump / "6.txt").write_text(
                json.dumps({"m_Name": "Hull", "m_Shader": {"Name": "Standard"}})
            )
            (dump / "7.txt").write_text(
                json.dumps(
                    {"m_Name": "x_basewaterfog", "m_Shader": {"Name": "FogVolume"}}
                )
            )
            rows = (dump / "assets.xml").read_text()
            extra = "".join(
                f"<Asset><Name>{name}</Name><Type>{kind}</Type>"
                f"<PathID>{ident}</PathID><Source>owned</Source></Asset>"
                for ident, name, kind in [
                    (5, "Renderer", "MeshRenderer"),
                    (6, "Hull", "Material"),
                    (7, "Fog", "Material"),
                ]
            )
            (dump / "assets.xml").write_text(rows.replace("</Assets>", extra + "</Assets>"))
            (meshes / "4.obj").write_text(
                "v 0 0 0\nv -2 0 0\nv 0 3 0\nv 0 0 4\n"
                "vt 0 0\nvt 1 0\nvt 0 1\nvt 1 1\n"
                "g part_0\nf 1/1 2/2 3/3 4/4\n"
                "g fog_1\nf 1/1 9/2 3/3\n"
            )
            out = root / "model.bin"
            appearance = {}
            result = build_model(
                dump,
                meshes,
                "Synthetic",
                99,
                out,
                appearance=appearance,
                root_override=(1, "owned"),
                surface_filter=lambda doc: not doc.get("m_Name", "").startswith(
                    "x_basewaterfog"
                ),
            )
            self.assertTrue(result)
            raw = out.read_bytes()
            # Quad fan-triangulates to two triangles over four vertices;
            # the invalid fog face is skipped with its material.
            self.assertEqual(struct.unpack_from("<II", raw, 8), (4, 6))
            self.assertEqual(
                appearance["uv"],
                [[0, 0], [0, 1], [1, 0], [0, 0], [1, 1], [0, 1]],
            )
            self.assertEqual(
                appearance["batches"], [{"start": 0, "count": 6, "material": 0}]
            )
            # Cached second build is byte-identical.
            again = root / "again.bin"
            build_model(
                dump,
                meshes,
                "Synthetic",
                99,
                again,
                root_override=(1, "owned"),
                surface_filter=lambda doc: not doc.get("m_Name", "").startswith(
                    "x_basewaterfog"
                ),
            )
            self.assertEqual(again.read_bytes(), raw)

    def test_model_skips_stripped_records_and_uses_rect_transform(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            dump, meshes = self.fixture(root)
            # Root hierarchy node is a RectTransform in this variant.
            rows = (dump / "assets.xml").read_text().replace(
                "<Type>Transform</Type>", "<Type>RectTransform</Type>"
            )
            extra_records = [
                (5, "Renderer", "MeshRenderer", {
                    "m_GameObject": {"m_PathID": 1},
                    "m_Materials": [{"m_FileID": 0, "m_PathID": 6}],
                }),
                (6, "Hull", "Material", {
                    "m_Name": "Hull", "m_Shader": {"Name": "Standard"},
                }),
                (8, "StrippedTransform", "Transform", {"m_PathID": 8}),
                (9, "StrippedRenderer", "MeshRenderer", {"m_PathID": 9}),
                (10, "StrippedFilter", "MeshFilter", {
                    "m_PathID": 10,
                    "m_Mesh": {"m_FileID": 0, "m_PathID": 4},
                }),
            ]
            extra = ""
            for ident, name, kind, doc in extra_records:
                (dump / f"{ident}.txt").write_text(json.dumps(doc))
                extra += (
                    f"<Asset><Name>{name}</Name><Type>{kind}</Type>"
                    f"<PathID>{ident}</PathID><Source>owned</Source></Asset>"
                )
            (dump / "assets.xml").write_text(
                rows.replace("</Assets>", extra + "</Assets>")
            )
            out = root / "model.bin"
            self.assertTrue(
                build_model(
                    dump, meshes, "Synthetic", 99, out,
                    root_override=(1, "owned"),
                )
            )
            self.assertEqual(
                struct.unpack_from("<II", out.read_bytes(), 8), (3, 3)
            )

    def test_external_mesh_pointer_is_not_joined_by_pathid(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            dump, meshes = self.fixture(root)
            f = dump / "3.txt"
            doc = json.loads(f.read_text())
            doc["m_Mesh"]["m_FileID"] = 1
            f.write_text(json.dumps(doc))
            self.assertIsNone(
                build_model(dump, meshes, "Synthetic", 99, root / "bad.bin")
            )


if __name__ == "__main__":
    unittest.main()
