"""Fragment tech selection, candidate order and index publishing."""

import json, struct, tempfile, unittest
from pathlib import Path

from extract_fragment_models import (
    attempt_variants,
    candidate_records,
    fragment_techs,
    mesh_name,
    publish_models,
)

METADATA = {
    "types": [
        {
            "id": "a",
            "name": "Seamoth fragment",
            "tech": "SeamothFragment",
            "prefab": "WorldEntities/Fragments/SeamothFragment.prefab",
        },
        {
            "id": "b",
            "name": "Seamoth fragment 2",
            "tech": "SeamothFragment",
            "prefab": "WorldEntities/Fragments/SeamothFragment2.prefab",
        },
        {
            "id": "c",
            "name": "Battery charger fragment",
            "tech": "BatteryChargerFragment",
            "prefab": "WorldEntities/Fragments/BatteryChargerFragment.prefab",
        },
        {
            "id": "d",
            "name": "Peeper",
            "tech": "Peeper",
            "prefab": "WorldEntities/Creatures/Peeper.prefab",
        },
    ]
}
CATALOG = {
    "a": {"name": "Seamoth fragment", "kind": "Fragment"},
    "b": {"name": "Seamoth fragment", "kind": "Fragment"},
    "c": {"name": "Battery charger fragment", "kind": "Fragment"},
    "d": {"name": "Peeper", "kind": "Fauna"},
}


def write_mesh(path):
    vertices = [(0, 0, 0), (1, 0, 0), (0, 1, 1)]
    path.write_bytes(
        b"ATLAS3D1"
        + struct.pack("<II6f", 3, 3, 0, 0, 0, 1, 1, 1)
        + b"".join(struct.pack("<6f", *v, 0, 1, 0) for v in vertices)
        + struct.pack("<3I", 0, 1, 2)
    )
    return path


def appearance(texture_id="42"):
    return dict(
        schema_version=1,
        unresolved=False,
        uv=[[0, 0], [1, 0], [0, 1]],
        materials=[
            dict(
                color=[1, 1, 1, 1],
                texture_id=texture_id,
                texture_source="shared.bundle",
            )
        ],
        batches=[dict(start=0, count=3, material=0)],
    )


class FragmentModelsTests(unittest.TestCase):
    def test_planning_scan_routes_select_fragment_techs(self):
        planning = {
            "names": {"SeamothFragment": "Seamoth fragment"},
            "blueprints": {
                "Seamoth": [
                    {
                        "kind": "scan",
                        "tech": "SeamothFragment",
                        "count": 3,
                        "is_fragment": True,
                    }
                ],
                "SeamothUpgrade": [
                    {
                        "kind": "scan",
                        "tech": "SeamothFragment",
                        "count": 1,
                        "is_fragment": True,
                    },
                    {"kind": "scan", "tech": "Peeper", "is_fragment": False},
                ],
                "BatteryCharger": [
                    {"kind": "analysis", "tech": "BatteryChargerFragment"}
                ],
            },
        }
        records, source = fragment_techs(planning, METADATA, CATALOG)
        self.assertEqual(source, "planning")
        self.assertEqual(
            records,
            [
                {
                    "tech": "SeamothFragment",
                    "name": "Seamoth fragment",
                    "unlocks": ["Seamoth", "SeamothUpgrade"],
                }
            ],
        )

    def test_catalog_fallback_without_planning_fragment_routes(self):
        stale = {"blueprints": {"Seamoth": [{"kind": "scan", "tech": "SeamothFragment"}]}}
        for planning in (None, stale):
            records, source = fragment_techs(planning, METADATA, CATALOG)
            self.assertEqual(source, "catalog")
            self.assertEqual(
                [r["tech"] for r in records],
                ["BatteryChargerFragment", "SeamothFragment"],
            )

    def test_candidates_prefer_enttech_then_world_variants(self):
        mapping = {
            "SeamothFragment": [
                {
                    "id": "a",
                    "prefab": "WorldEntities/Fragments/SeamothFragment.prefab",
                    "stem": "seamothfragment",
                }
            ]
        }
        candidates = candidate_records("SeamothFragment", mapping, METADATA)
        self.assertEqual([c["id"] for c in candidates], ["a", "b"])

    def test_attempt_variants_builds_every_candidate_and_reports_failures(self):
        record = {"tech": "SeamothFragment", "name": "Seamoth fragment"}
        candidates = candidate_records("SeamothFragment", {}, METADATA)
        self.assertEqual([c["name"] for c in candidates], ["Seamoth fragment", "Seamoth fragment 2"])

        def build_one(candidate):
            if candidate["id"] == "a":
                raise ValueError("No authored prefab dependency entry")
            return dict(mesh="built.bin", appearance={})

        built, omitted = attempt_variants(record, candidates, build_one)
        self.assertEqual([m["variant"] for m in built], ["Seamoth fragment 2"])
        self.assertEqual([o["variant"] for o in omitted], ["Seamoth fragment"])
        self.assertIn("No authored prefab", omitted[0]["reason"])
        built, omitted = attempt_variants(record, [], build_one)
        self.assertEqual(built, [])
        self.assertIn("No prefab candidate", omitted[0]["reason"])

    def test_publish_writes_index_mesh_sidecar_and_texture(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            mesh = write_mesh(root / "built.bin")
            image = root / "42.png"
            image.write_bytes(b"png-bytes")
            output = root / "fragment-models"
            output.mkdir()
            (output / "index.json").write_text(
                json.dumps({"schema_version": 1, "models": [], "omitted": []})
            )
            (output / "Stale.bin").write_bytes(b"stale")
            document = publish_models(
                [
                    dict(
                        tech="SeamothFragment",
                        name="Seamoth fragment",
                        mesh=mesh,
                        appearance=appearance(),
                        prefab="WorldEntities/Fragments/SeamothFragment.prefab",
                        class_id="a",
                        unlocks=["Seamoth"],
                    ),
                    dict(
                        tech="BatteryChargerFragment",
                        name="Battery charger fragment",
                        mesh=mesh,
                        appearance=appearance(texture_id="missing"),
                    ),
                ],
                [dict(tech="NoPrefabFragment", name="No prefab", reason="none")],
                output,
                lambda ident, source: image if ident == "42" else None,
            )
            self.assertEqual(
                [(m["tech"], m["name"], m["mesh"]) for m in document["models"]],
                [("SeamothFragment", "Seamoth fragment", "SeamothFragment.bin")],
            )
            self.assertEqual(
                [o["tech"] for o in document["omitted"]],
                ["BatteryChargerFragment", "NoPrefabFragment"],
            )
            self.assertIn("Missing texture", document["omitted"][0]["reason"])
            self.assertFalse((output / "Stale.bin").exists())
            index = json.loads((output / "index.json").read_text())
            self.assertEqual(index["models"], document["models"])
            sidecar = json.loads(
                (output / "textures/SeamothFragment.json").read_text()
            )
            self.assertEqual(sidecar["uv_file"], "SeamothFragment.uv.bin")
            self.assertEqual(
                (output / "textures/SeamothFragment.uv.bin").stat().st_size, 24
            )
            texture = sidecar["materials"][0]["texture"]
            self.assertTrue(texture.endswith(".png"))
            self.assertEqual(
                (output / "textures" / texture).read_bytes(), b"png-bytes"
            )
            self.assertEqual(
                (output / "SeamothFragment.bin").read_bytes()[:8], b"ATLAS3D1"
            )

    def test_publish_keeps_every_variant_with_unique_meshes(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            mesh = write_mesh(root / "built.bin")
            image = root / "42.png"
            image.write_bytes(b"png-bytes")
            records = [
                dict(tech="SeamothFragment", name="Seamoth fragment", variant="Seamoth fragment", variant_key="SeamothFragment-aaaaaaaa", mesh=mesh, appearance=appearance(), prefab="WorldEntities/Fragments/SeamothFragment.prefab", class_id="a"),
                dict(tech="SeamothFragment", name="Seamoth fragment", variant="Seamoth fragment 2", variant_key="SeamothFragment2-bbbbbbbb", mesh=mesh, appearance=appearance(), prefab="WorldEntities/Fragments/SeamothFragment2.prefab", class_id="b"),
            ]
            document = publish_models(records, [], root / "out", lambda ident, source: image)
            self.assertEqual([m["variant"] for m in document["models"]], ["Seamoth fragment", "Seamoth fragment 2"])
            meshes = [m["mesh"] for m in document["models"]]
            self.assertEqual(len(set(meshes)), 2)
            for name in meshes:
                self.assertTrue((root / "out" / name).is_file())

    def test_malformed_inputs_and_string_false_do_not_select(self):
        records, source = fragment_techs(
            {"names": [], "blueprints": {"Seamoth": [{"kind": "scan", "tech": "SeamothFragment", "is_fragment": "false"}]}},
            {"types": ["bad", {"id": ["x"], "tech": "SeamothFragment"}]},
            {"a": "bad"},
        )
        self.assertEqual((records, source), ([], "catalog"))
        self.assertEqual(candidate_records("SeamothFragment", {"SeamothFragment": [{"prefab": 3}]}, {"types": "bad"}), [])

    def test_attempt_variants_isolates_os_errors(self):
        record = {"tech": "SeamothFragment", "name": "Seamoth fragment"}
        candidates = candidate_records("SeamothFragment", {}, METADATA)
        built, omitted = attempt_variants(
            record, candidates, lambda candidate: (_ for _ in ()).throw(OSError("gone"))
        )
        self.assertEqual(built, [])
        self.assertEqual(len(omitted), 2)
        self.assertIn("OSError", omitted[0]["reason"])

    def test_publish_refuses_unmarked_output_and_renames_collisions(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            mesh = write_mesh(root / "built.bin")
            image = root / "42.png"
            image.write_bytes(b"png")
            output = root / "out"
            output.mkdir()
            (output / "keep.txt").write_text("keep")
            with self.assertRaisesRegex(ValueError, "Refusing"):
                publish_models([], [], output, lambda i, s: image)
            self.assertEqual((output / "keep.txt").read_text(), "keep")
            records = [
                dict(tech="A/B", name="A", mesh=mesh, appearance=appearance(), prefab="a", class_id="1"),
                dict(tech="A-B", name="B", mesh=mesh, appearance=appearance(), prefab="b", class_id="2"),
            ]
            document = publish_models(records, [], root / "clean", lambda i, s: image)
            self.assertEqual(len({m["mesh"] for m in document["models"]}), 2)
            header_only = root / "header.bin"
            header_only.write_bytes(b"ATLAS3D1" + struct.pack("<II6f", 3, 3, 0, 0, 0, 1, 1, 1))
            bad_uv = appearance()
            bad_uv["uv"] = [[0, 0, 0], [1, 0], [0, 1]]
            document = publish_models(
                [
                    dict(tech="Header", name="Header", mesh=header_only, appearance=appearance()),
                    dict(tech="BadUv", name="BadUv", mesh=mesh, appearance=bad_uv),
                ],
                [],
                root / "bad",
                lambda i, s: image,
            )
            self.assertEqual(document["models"], [])
            self.assertEqual(len(document["omitted"]), 2)

    def test_publish_empty_catalog_unavailable_index(self):
        with tempfile.TemporaryDirectory() as temp:
            document = publish_models(
                [],
                [{"tech": "SeamothFragment", "reason": "catalog unavailable"}],
                Path(temp) / "out",
                lambda ident, source: None,
                provenance={"warnings": ["Addressables catalog unavailable (ValueError: bad)"]},
                require_models=False,
            )
            self.assertEqual(document["models"], [])
            self.assertEqual(len(document["omitted"]), 1)

    def test_publish_omits_uv_mismatch_and_mesh_name_is_relative(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            mesh = write_mesh(root / "built.bin")
            bad = appearance()
            bad["uv"] = [[0, 0]]
            document = publish_models(
                [dict(tech="../Evil Fragment", name="Evil", mesh=mesh, appearance=bad)],
                [],
                root / "out",
                lambda ident, source: None,
            )
            self.assertEqual(document["models"], [])
            self.assertIn("UV table", document["omitted"][0]["reason"])
        self.assertEqual(mesh_name("../Evil Fragment"), "Evil-Fragment.bin")

    def test_publish_reclassifies_discarding_cutout_and_keeps_texture(self):
        # Stale _EnableCutOff without _Mode over a low-alpha
        # texture: the published batch must not discard everything,
        # and the guard's cloned material keeps its texture.
        from PIL import Image

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            mesh = write_mesh(root / "built.bin")
            image = root / "42.png"
            Image.new("RGBA", (2, 2), (200, 200, 200, 26)).save(image)
            stale = appearance()
            stale["materials"][0].update(
                alpha_mode=1,
                cutoff=0.5,
                blend_src=1,
                blend_dst=0,
                authored_mode=None,
                authored_enable_cutoff=1.0,
                authored_cutoff=0.5,
            )
            document = publish_models(
                [dict(tech="SeamothFragment", name="Seamoth fragment", mesh=mesh, appearance=stale)],
                [],
                root / "out",
                lambda ident, source: image,
            )
            self.assertEqual(document["material_version"], 5)
            sidecar = json.loads(
                (root / "out/textures/SeamothFragment.json").read_text()
            )
            batch = sidecar["batches"][0]
            clone = sidecar["materials"][batch["material"]]
            self.assertEqual(clone["alpha_mode"], 0)
            self.assertIsNone(clone["source_policy"]["_Mode"])
            self.assertEqual(clone["source_policy"]["_EnableCutOff"], 1.0)
            self.assertTrue(clone["texture"].endswith(".png"))
            self.assertTrue((root / "out/textures" / clone["texture"]).is_file())
            self.assertNotIn("authored_mode", clone)


if __name__ == "__main__":
    unittest.main()
