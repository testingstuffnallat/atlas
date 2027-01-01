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


class PrefabSpawnModelTests(unittest.TestCase):
    """Plain PrefabSpawn separate roots expand into static models.

    Regression shape: a scanner-room-style console root whose
    fabricator is a separate prefab root instantiated by an automatic
    PrefabSpawn, with an FX glow renderer inside the spawned prefab.
    """

    def fixture(self, root, spawn_text=None, extra_spawners=()):
        dump = root / "dump"
        dump.mkdir()
        rows = []
        meshes = {}

        def add(ident, name, kind, source, document):
            path = dump / f"{source}-{ident}.txt"
            path.write_text(
                document if isinstance(document, str) else json.dumps(document)
            )
            rows.append([ident, name, kind, source, str(path)])
            return path

        def go(ident, name, source):
            add(ident, name, "GameObject", source, {"m_Name": name})

        def transform(ident, owner, father, source, position=(0, 0, 0), scale=(1, 1, 1)):
            add(
                ident,
                "Transform",
                "Transform",
                source,
                {
                    "m_GameObject": {"m_PathID": owner},
                    "m_Father": {"m_FileID": 0, "m_PathID": father},
                    "m_LocalPosition": dict(zip("XYZ", position)),
                    "m_LocalRotation": {"X": 0, "Y": 0, "Z": 0, "W": 1},
                    "m_LocalScale": dict(zip("XYZ", scale)),
                },
            )

        def mesh(ident, source, points=((0, 0, 0), (-1, 0, 0), (0, 0, 1))):
            add(ident, "Geometry", "Mesh", source, {})
            path = root / f"mesh-{source}-{ident}.obj"
            path.write_text(
                "".join(f"v {x} {y} {z}\n" for x, y, z in points)
                + "vt 0 0\nvt 1 0\nvt 0 1\n"
                + "g part_0\nf 1/1 2/2 3/3\n"
            )
            meshes[f"{source}|{ident}"] = str(path)

        def surface(owner, filter_id, renderer_id, mesh_id, material_id,
                    material_name, source):
            add(
                filter_id,
                "MeshFilter",
                "MeshFilter",
                source,
                {
                    "m_PathID": filter_id,
                    "m_GameObject": {"m_PathID": owner},
                    "m_Mesh": {"m_FileID": 0, "m_PathID": mesh_id},
                },
            )
            add(
                renderer_id,
                "MeshRenderer",
                "MeshRenderer",
                source,
                {
                    "m_PathID": renderer_id,
                    "m_GameObject": {"m_PathID": owner},
                    "m_Materials": [{"m_FileID": 0, "m_PathID": material_id}],
                },
            )
            add(
                material_id,
                material_name,
                "Material",
                source,
                {"m_Name": material_name, "m_Shader": {"Name": "Standard"}},
            )

        # Console root in CAB-root; fabricator root in CAB-fab, joined
        # only by the PrefabSpawn pointer through links.
        go(1, "MapRoomFunctionality", "CAB-root")
        transform(2, 1, 0, "CAB-root")
        go(3, "FabricatorSpawn", "CAB-root")
        transform(4, 3, 2, "CAB-root", position=(2, 0, 0))
        add(
            5,
            "PrefabSpawn",
            "MonoBehaviour",
            "CAB-root",
            spawn_text
            or (
                "MonoBehaviour Base\n"
                "\tPPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 3\n"
                "\tSInt32 spawnType = 2\n"
                "\tbool usePrefabTransformAsLocal = False\n"
                "\tbool useCurrentTransformAsLocal = False\n"
                "\tbool keepScale = True\n"
                "\tPPtr<Transform> attachToParent\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 0\n"
                "\tbool deactivateOnSpawn = False\n"
                "\tbool inheritLayer = False\n"
                "\tPPtr<GameObject> prefab\n\t\tint m_FileID = 1\n\t\tSInt64 m_PathID = 101\n"
            ),
        )
        for ident, text in extra_spawners:
            add(ident, "PrefabSpawn", "MonoBehaviour", "CAB-root", text)
        # Screen stays, authored-inactive upgrade slot stays out, and
        # the hologram blip's FX material does not become a surface.
        go(6, "Screen", "CAB-root")
        transform(7, 6, 2, "CAB-root", position=(0, 3, 0))
        mesh(8, "CAB-root")
        surface(6, 9, 10, 8, 11, "ScreenMaterial", "CAB-root")
        go(12, "UpgradeSlot", "CAB-root")
        transform(13, 12, 2, "CAB-root", position=(0, 5, 0))
        mesh(14, "CAB-root")
        surface(12, 15, 16, 14, 17, "UpgradeMaterial", "CAB-root")
        go(18, "RoomBlip", "CAB-root")
        transform(19, 18, 2, "CAB-root", position=(0, 7, 0))
        mesh(20, "CAB-root")
        surface(18, 21, 22, 20, 23, "x_blip", "CAB-root")

        go(101, "MapRoomFabricator", "CAB-fab")
        transform(102, 101, 0, "CAB-fab", position=(10, 0, 0), scale=(2, 2, 2))
        mesh(103, "CAB-fab")
        surface(101, 104, 105, 103, 106, "FabricatorMaterial", "CAB-fab")
        go(107, "x_glow", "CAB-fab")
        transform(108, 107, 102, "CAB-fab", position=(0, 9, 0))
        mesh(109, "CAB-fab")
        surface(107, 110, 111, 109, 112, "GlowMaterial", "CAB-fab")
        go(113, "Hologram", "CAB-fab")
        transform(114, 113, 102, "CAB-fab", position=(0, 11, 0))
        mesh(115, "CAB-fab")
        surface(113, 116, 117, 115, 118, "x_hologram", "CAB-fab")

        (dump / "asset-index.json").write_text(json.dumps(rows))
        (dump / "mesh-index.json").write_text(json.dumps(meshes))
        (dump / "render-state.json").write_text(
            json.dumps(
                {
                    "CAB-root": {
                        "12": {"kind": "GameObject", "active": False},
                    },
                    "CAB-fab": {},
                }
            )
        )
        return dump

    def build(self, root, dump):
        appearance = {}
        result = build_model(
            dump,
            dump,
            "MapRoomFunctionality",
            -1,
            root / "model.bin",
            links={("CAB-root", 1): "CAB-fab"},
            appearance=appearance,
            root_override=(1, "CAB-root"),
        )
        return result, appearance

    def vertices(self, root):
        raw = (root / "model.bin").read_bytes()
        count, indices = struct.unpack_from("<II", raw, 8)
        points = [
            struct.unpack_from("<3f", raw, 40 + i * 24) for i in range(count)
        ]
        return points, indices

    def test_separate_spawned_root_expands_and_glow_is_absent(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            result, appearance = self.build(root, self.fixture(root))
            self.assertTrue(result)
            points, indices = self.vertices(root)
            # Screen triangle plus fabricator triangle. The x_glow
            # renderer, x_hologram/x_blip materials and the inactive
            # upgrade slot contribute nothing.
            self.assertEqual((len(points), indices), (6, 6))
            # keepScale: prefab root position (10,0,0) is zeroed under
            # the spawner at x=2, authored scale 2 is retained, so the
            # fabricator triangle spans x 2..4 at y=0.
            self.assertIn((2.0, 0.0, 0.0), points)
            self.assertIn((4.0, 0.0, 0.0), points)
            self.assertIn((2.0, 0.0, 2.0), points)
            # Screen material key keeps its own source; fabricator
            # material key is source-qualified to the spawned source,
            # so same-PathID materials cannot collide.
            self.assertEqual(
                {
                    (m["material_source"], m["material_name"])
                    for m in appearance["materials"]
                },
                {
                    ("CAB-root", "ScreenMaterial"),
                    ("CAB-fab", "FabricatorMaterial"),
                },
            )

    def test_manual_and_deactivated_spawns_do_not_expand(self):
        for label, spawn_type, deactivate in (
            ("manual", 4, "False"),
            ("intermittent", 1, "False"),
            ("deactivated", 2, "True"),
        ):
            with self.subTest(label=label), tempfile.TemporaryDirectory() as t:
                root = Path(t)
                text = (
                    "MonoBehaviour Base\n"
                    "\tPPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 3\n"
                    f"\tSInt32 spawnType = {spawn_type}\n"
                    "\tbool keepScale = True\n"
                    f"\tbool deactivateOnSpawn = {deactivate}\n"
                    "\tPPtr<GameObject> prefab\n\t\tint m_FileID = 1\n\t\tSInt64 m_PathID = 101\n"
                )
                result, _appearance = self.build(
                    root, self.fixture(root, spawn_text=text)
                )
                self.assertTrue(result)
                points, _indices = self.vertices(root)
                # Only the screen triangle remains.
                self.assertEqual(len(points), 3)

    def test_spawn_cycle_terminates_with_one_fabricator(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            dump = self.fixture(root)
            # A spawner inside the fabricator pointing back at the
            # console root is a cycle, not infinite recursion.
            rows = json.loads((dump / "asset-index.json").read_text())
            cycle = dump / "CAB-fab-120.txt"
            cycle.write_text(
                "MonoBehaviour Base\n"
                "\tPPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 101\n"
                "\tSInt32 spawnType = 0\n"
                "\tPPtr<GameObject> prefab\n\t\tint m_FileID = 1\n\t\tSInt64 m_PathID = 1\n"
            )
            rows.append([120, "PrefabSpawn", "MonoBehaviour", "CAB-fab", str(cycle)])
            (dump / "asset-index.json").write_text(json.dumps(rows))
            appearance = {}
            result = build_model(
                dump,
                dump,
                "MapRoomFunctionality",
                -1,
                root / "model.bin",
                links={("CAB-root", 1): "CAB-fab", ("CAB-fab", 1): "CAB-root"},
                appearance=appearance,
                root_override=(1, "CAB-root"),
            )
            self.assertTrue(result)
            points, _indices = self.vertices(root)
            self.assertEqual(len(points), 6)

    def test_spawn_transform_semantics(self):
        from extract_encyclopedia_prefabs import parse_prefab_spawn, spawn_local_matrix

        spawner = {
            "m_LocalPosition": {"X": 5, "Y": 0, "Z": 0},
            "m_LocalRotation": {"X": 0, "Y": 0, "Z": 0, "W": 1},
            "m_LocalScale": {"X": 1, "Y": 1, "Z": 1},
        }
        prefab = {
            "m_LocalPosition": {"X": 10, "Y": 0, "Z": 0},
            "m_LocalRotation": {"X": 0, "Y": 0, "Z": 0, "W": 1},
            "m_LocalScale": {"X": 2, "Y": 2, "Z": 2},
        }

        def local(fields):
            spawn = parse_prefab_spawn(
                "".join(f"\tbool {name} = {value}\n" for name, value in fields)
            )
            matrix = spawn_local_matrix(spawn, spawner, prefab)
            return matrix[0][3], matrix[0][0]

        self.assertEqual(
            local([("usePrefabTransformAsLocal", "True")]), (10, 2)
        )
        self.assertEqual(
            local([("useCurrentTransformAsLocal", "True")]), (5, 2)
        )
        self.assertEqual(local([("keepScale", "True")]), (0, 2))
        self.assertEqual(local([("keepScale", "False")]), (0, 1))


    def test_two_spawners_instantiate_two_fabricators(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            second = (
                "MonoBehaviour Base\n"
                "\tPPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 6\n"
                "\tSInt32 spawnType = 0\n"
                "\tbool keepScale = True\n"
                "\tPPtr<GameObject> prefab\n\t\tint m_FileID = 1\n\t\tSInt64 m_PathID = 101\n"
            )
            result, _appearance = self.build(
                root, self.fixture(root, extra_spawners=[(24, second)])
            )
            self.assertTrue(result)
            points, _indices = self.vertices(root)
            # Screen plus two fabricator instances (spawner x=2 and
            # screen y=3), each with its own transform.
            self.assertEqual(len(points), 9)
            self.assertIn((0.0, 3.0, 0.0), points)

    def test_attach_to_parent_places_spawn_under_attach_transform(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            text = (
                "MonoBehaviour Base\n"
                "\tPPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 3\n"
                "\tSInt32 spawnType = 2\n"
                "\tbool keepScale = True\n"
                "\tPPtr<Transform> attachToParent\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = 7\n"
                "\tPPtr<GameObject> prefab\n\t\tint m_FileID = 1\n\t\tSInt64 m_PathID = 101\n"
            )
            result, _appearance = self.build(
                root, self.fixture(root, spawn_text=text)
            )
            self.assertTrue(result)
            points, _indices = self.vertices(root)
            self.assertEqual(len(points), 6)
            # Fabricator sits under the screen transform (y=3), not
            # under the spawner transform (x=2).
            self.assertIn((0.0, 3.0, 0.0), points)
            self.assertNotIn((2.0, 0.0, 0.0), points)

    def test_spawned_lod_variants_keep_best_level_only(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            dump = self.fixture(root)
            rows = json.loads((dump / "asset-index.json").read_text())
            for ident, name, y in ((120, "Wall_LOD1", 20), (130, "Wall_LOD0", 30)):
                go_path = dump / f"CAB-fab-{ident}.txt"
                go_path.write_text(json.dumps({"m_Name": name}))
                rows.append([ident, name, "GameObject", "CAB-fab", str(go_path)])
                transform_path = dump / f"CAB-fab-{ident + 1}.txt"
                transform_path.write_text(
                    json.dumps(
                        {
                            "m_GameObject": {"m_PathID": ident},
                            "m_Father": {"m_FileID": 0, "m_PathID": 102},
                            "m_LocalPosition": {"X": 0, "Y": y, "Z": 0},
                            "m_LocalRotation": {"X": 0, "Y": 0, "Z": 0, "W": 1},
                            "m_LocalScale": {"X": 1, "Y": 1, "Z": 1},
                        }
                    )
                )
                rows.append(
                    [ident + 1, "Transform", "Transform", "CAB-fab", str(transform_path)]
                )
                filter_path = dump / f"CAB-fab-{ident + 2}.txt"
                filter_path.write_text(
                    json.dumps(
                        {
                            "m_PathID": ident + 2,
                            "m_GameObject": {"m_PathID": ident},
                            "m_Mesh": {"m_FileID": 0, "m_PathID": 103},
                        }
                    )
                )
                rows.append(
                    [ident + 2, "MeshFilter", "MeshFilter", "CAB-fab", str(filter_path)]
                )
                renderer_path = dump / f"CAB-fab-{ident + 3}.txt"
                renderer_path.write_text(
                    json.dumps(
                        {
                            "m_PathID": ident + 3,
                            "m_GameObject": {"m_PathID": ident},
                            "m_Materials": [{"m_FileID": 0, "m_PathID": 106}],
                        }
                    )
                )
                rows.append(
                    [
                        ident + 3,
                        "MeshRenderer",
                        "MeshRenderer",
                        "CAB-fab",
                        str(renderer_path),
                    ]
                )
            (dump / "asset-index.json").write_text(json.dumps(rows))
            result, _appearance = self.build(root, dump)
            self.assertTrue(result)
            points, _indices = self.vertices(root)
            # Screen, fabricator, and Wall_LOD0 only: LOD1 at local
            # y=20 (world y=40 under fabricator scale 2) is dropped,
            # LOD0 at local y=30 (world y=60) is kept.
            self.assertEqual(len(points), 9)
            self.assertTrue(any(point[1] == 60.0 for point in points))
            self.assertFalse(any(point[1] == 40.0 for point in points))


if __name__ == "__main__":
    unittest.main()
