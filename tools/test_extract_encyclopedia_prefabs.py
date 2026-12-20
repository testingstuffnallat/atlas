import json
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

from extract_encyclopedia_prefabs import extract, read_components
from extract_model_textures import material_bindings
from prefab_dump import PREFAB_DUMP_TYPES, dump_complete, dump_usable


class EncyclopediaPrefabExtractTests(unittest.TestCase):
    def test_extract_fingerprints_schema_probe(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game = root / "game"
            bundles = game / "StreamingAssets/aa/StandaloneWindows64"
            bundles.mkdir(parents=True)
            (bundles / "dummy.bundle").write_bytes(b"bundle")
            unmanaged = game / "StreamingAssets/SNUnmanagedData"
            unmanaged.mkdir(parents=True)
            (unmanaged / "prefabs.db").write_bytes(struct.pack("<i", 0))
            (game / "Managed").mkdir()
            enttech = root / "EntTechData.txt"
            enttech.write_text("", encoding="utf-8")
            enum_path = root / "TechType.cs"
            enum_path.write_text("", encoding="utf-8")
            assetstudio = root / "AssetStudio.dll"
            assetstudio.write_bytes(b"assetstudio")
            schema_probe = root / "SchemaProbe.dll"
            schema_probe.write_bytes(b"schema-probe")

            result = extract(
                game,
                enttech,
                enum_path,
                assetstudio,
                schema_probe,
                "dotnet",
                root / "work",
                root / "output",
            )

            self.assertEqual(result["by_tech"], {})
            self.assertTrue(
                (root / "output/encyclopedia-prefab-data.json").is_file()
            )


class CompleteExistingDumpTests(unittest.TestCase):
    def test_mature_plant_scalars_from_complete_existing_dump(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            game = root / "game"
            bundles = game / "StreamingAssets/aa/StandaloneWindows64"
            bundles.mkdir(parents=True)
            (bundles / "authored_plant.prefab_x.bundle").write_bytes(b"bundle")
            unmanaged = game / "StreamingAssets/SNUnmanagedData"
            unmanaged.mkdir(parents=True)

            def entry(value):
                raw = value.encode()
                return bytes([len(raw)]) + raw

            (unmanaged / "prefabs.db").write_bytes(
                struct.pack("<i", 1)
                + entry("id1")
                + entry("World/authored_plant.prefab")
            )
            (game / "Managed").mkdir()
            enttech = root / "EntTechData.txt"
            enttech.write_text(
                'string prefabName = "authored_plant"\n'
                "SInt32 techType = 9\n",
                encoding="utf-8",
            )
            enum_path = root / "TechType.cs"
            enum_path.write_text("TreeType = 9,\n", encoding="utf-8")
            assetstudio = root / "AssetStudio.dll"
            assetstudio.write_bytes(b"assetstudio")
            schema_probe = root / "SchemaProbe.dll"
            schema_probe.write_bytes(b"schema-probe")
            dump = root / "existing/authored_plant"
            dump.mkdir(parents=True)
            (dump / "assets.xml").write_text(
                "<Assets>"
                "<Asset><Name>authored_plant</Name><Type>GameObject</Type>"
                "<PathID>1</PathID><Source>CAB-plant</Source></Asset>"
                "<Asset><Name>Eatable</Name><Type>MonoBehaviour</Type>"
                "<PathID>2</PathID><Source>CAB-plant</Source></Asset>"
                "<Asset><Name>GrowingPlant</Name><Type>MonoBehaviour</Type>"
                "<PathID>3</PathID><Source>CAB-plant</Source></Asset>"
                "</Assets>",
                encoding="utf-8",
            )
            (dump / "1.txt").write_text("GameObject Base\n", encoding="utf-8")
            (dump / "2.txt").write_text(
                "MonoBehaviour Base\n\tfloat foodValue = 20\n"
                "\tfloat waterValue = 5\n",
                encoding="utf-8",
            )
            (dump / "3.txt").write_text(
                "MonoBehaviour Base\n\tfloat growthDuration = 400\n",
                encoding="utf-8",
            )

            # Another test module points ATLAS_BUNDLE_DIR at its own
            # fixture at import time; this fixture is self-contained.
            with mock.patch.dict(os.environ):
                os.environ.pop("ATLAS_BUNDLE_DIR", None)
                result = extract(
                    game,
                    enttech,
                    enum_path,
                    assetstudio,
                    schema_probe,
                    "dotnet",
                    root / "work",
                    root / "output",
                    existing=root / "existing",
                )

            self.assertEqual(result["extraction_version"], 10)
            scalars = result["by_tech"]["TreeType"]["scalars"]
            self.assertEqual(scalars["Eatable"]["foodValue"], 20)
            self.assertEqual(scalars["GrowingPlant"]["growthDuration"], 400)
            self.assertNotIn(
                "unresolved_prefabs", result["by_tech"]["TreeType"]
            )


class PrefabDumpCompletenessTests(unittest.TestCase):
    def test_dump_types_include_game_objects(self):
        # Prefabs without a TechTag resolve by authored GameObject
        # name; a MonoBehaviour-only dump empties their scalars.
        self.assertIn("gameObject", PREFAB_DUMP_TYPES.split(","))
        self.assertIn("monoBehaviour", PREFAB_DUMP_TYPES.split(","))

    def test_mono_only_dump_is_not_complete(self):
        with tempfile.TemporaryDirectory() as tmp:
            dump = Path(tmp)
            (dump / "assets.xml").write_text(
                "<Assets><Asset><Name>Eatable</Name>"
                "<Type>MonoBehaviour</Type><PathID>2</PathID>"
                "<Source>CAB-plant</Source></Asset></Assets>",
                encoding="utf-8",
            )
            (dump / "2.txt").write_text("MonoBehaviour Base\n", encoding="utf-8")
            self.assertFalse(dump_complete(dump))
            # A listed GameObject with no exported file is not
            # complete either: type-filtered dumps still list the
            # assets they filtered out.
            (dump / "assets.xml").write_text(
                "<Assets><Asset><Name>authored_plant</Name>"
                "<Type>GameObject</Type><PathID>1</PathID>"
                "<Source>CAB-plant</Source></Asset>"
                "<Asset><Name>Eatable</Name>"
                "<Type>MonoBehaviour</Type><PathID>2</PathID>"
                "<Source>CAB-plant</Source></Asset></Assets>",
                encoding="utf-8",
            )
            self.assertFalse(dump_complete(dump))
            nested = dump / "CAB-plant"
            nested.mkdir()
            (nested / "authored_plant @1.txt").write_text(
                "GameObject Base\n", encoding="utf-8"
            )
            self.assertTrue(dump_complete(dump))

    def test_nested_hash_named_dump_resolves_components(self):
        # Batched/load-all dumps nest exported files under source
        # folders with "<name>_#<pathID>.txt" naming; looking only
        # flat beside assets.xml published empty scalars for every
        # prefab, emptying the Food and Garden lists.
        with tempfile.TemporaryDirectory() as tmp:
            dump = Path(tmp) / "CAB-plant"
            dump.mkdir(parents=True)
            (Path(tmp) / "assets.xml").write_text(
                "<Assets>"
                "<Asset><Name>authored_plant</Name><Type>GameObject</Type>"
                "<PathID>1</PathID><Source>CAB-plant</Source></Asset>"
                "<Asset><Name>Eatable</Name><Type>MonoBehaviour</Type>"
                "<PathID>2</PathID><Source>CAB-plant</Source></Asset>"
                "<Asset><Name>GrowingPlant</Name><Type>MonoBehaviour</Type>"
                "<PathID>3</PathID><Source>CAB-plant</Source></Asset>"
                "</Assets>",
                encoding="utf-8",
            )
            (dump / "authored_plant_#1.txt").write_text(
                "GameObject Base\n", encoding="utf-8"
            )
            (dump / "Eatable_#2.txt").write_text(
                "MonoBehaviour Base\n\tfloat foodValue = 20\n",
                encoding="utf-8",
            )
            (dump / "GrowingPlant @3.txt").write_text(
                "MonoBehaviour Base\n\tfloat growthDuration = 400\n",
                encoding="utf-8",
            )
            self.assertTrue(dump_complete(Path(tmp)))
            _sections, scalars, _documents = read_components(
                Path(tmp), "TreeType", 9, prefab_name="authored_plant"
            )
            self.assertEqual(scalars["Eatable"]["foodValue"], 20)
            self.assertEqual(scalars["GrowingPlant"]["growthDuration"], 400)


class ModelTextureBindingTests(unittest.TestCase):
    def test_textured_material_records_texture_source_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            material = root / "material.json"
            material.write_text(
                json.dumps(
                    {
                        "m_SavedProperties": {
                            "m_Colors": [],
                            "m_TexEnvs": [
                                {
                                    "Key": "_MainTex",
                                    "Value": {
                                        "m_Texture": {
                                            "m_FileID": 1,
                                            "m_PathID": 42,
                                        },
                                        "m_Scale": {"X": 1, "Y": 1},
                                        "m_Offset": {"X": 0, "Y": 0},
                                    },
                                }
                            ],
                        }
                    }
                ),
                encoding="utf-8",
            )
            model = root / "model.bin"
            model.write_bytes(b"model")
            assets = [(7, "Material", "Material", "CAB-source", material)]
            surface = [
                {
                    "material": {"m_FileID": 0, "m_PathID": 7},
                    "source": "CAB-source",
                    "uv": [0.0, 0.0],
                }
            ]

            result = material_bindings(
                assets,
                {("CAB-source", 1): "CAB-textures"},
                surface,
                model,
            )

            self.assertEqual(
                result["materials"][0]["texture_source"], "CAB-textures"
            )
            self.assertEqual(result["materials"][0]["texture_id"], "42")


class IncompleteDumpTests(unittest.TestCase):
    """A bundle with no GameObject/MonoBehaviour assets exports an
    empty dump folder with no assets.xml (the coral-reef scenery
    prefab in the import log). That must record the prefab unresolved
    or fall back to an incomplete existing dump, never abort."""

    def run_extract(self, root, stems, existing=None, export_behaviour=None):
        game = root / "game"
        bundles = game / "StreamingAssets/aa/StandaloneWindows64"
        bundles.mkdir(parents=True)
        unmanaged = game / "StreamingAssets/SNUnmanagedData"
        unmanaged.mkdir(parents=True)

        def entry(value):
            raw = value.encode()
            return bytes([len(raw)]) + raw

        db = struct.pack("<i", len(stems))
        enttech_lines = []
        enum_lines = []
        for i, (stem, tech) in enumerate(stems):
            (bundles / f"{stem}.prefab_x.bundle").write_bytes(b"bundle")
            db += entry(f"id{i}") + entry(f"World/{stem}.prefab")
            enttech_lines.append(
                f'string prefabName = "{stem}"\nSInt32 techType = {9 + i}\n'
            )
            enum_lines.append(f"{tech} = {9 + i},\n")
        (unmanaged / "prefabs.db").write_bytes(db)
        (game / "Managed").mkdir()
        enttech = root / "EntTechData.txt"
        enttech.write_text("".join(enttech_lines), encoding="utf-8")
        enum_path = root / "TechType.cs"
        enum_path.write_text("".join(enum_lines), encoding="utf-8")
        assetstudio = root / "AssetStudio.dll"
        assetstudio.write_bytes(b"assetstudio")
        schema_probe = root / "SchemaProbe.dll"
        schema_probe.write_bytes(b"schema-probe")

        def fake_export(destination):
            destination.mkdir(parents=True, exist_ok=True)
            if export_behaviour is not None:
                export_behaviour(destination)

        class FakeCache:
            def __init__(self, *args):
                pass

            def export_many(self, jobs):
                for job in jobs:
                    fake_export(Path(job["destination"]))

        def fake_run(command, **kwargs):
            fake_export(Path(command[command.index("-o") + 1]))

        with mock.patch.dict(os.environ):
            os.environ.pop("ATLAS_BUNDLE_DIR", None)
            with mock.patch(
                "asset_export_cache.ExportCache", FakeCache
            ), mock.patch(
                "extract_encyclopedia_prefabs.subprocess.run", fake_run
            ):
                return extract(
                    game,
                    enttech,
                    enum_path,
                    assetstudio,
                    schema_probe,
                    "dotnet",
                    root / "work",
                    root / "output",
                    existing=existing,
                )

    def test_empty_export_records_unresolved_instead_of_crashing(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_extract(
                Path(tmp), [("coral_reef_purple_mushrooms_01_01", "Coral")]
            )
            self.assertEqual(
                result["by_tech"]["Coral"]["unresolved_prefabs"],
                ["coral_reef_purple_mushrooms_01_01"],
            )
            # Unresolved records are not checkpointed: the checkpoint
            # fingerprint does not cover dump contents, so caching
            # empty scalars would survive a dump refresh.
            self.assertFalse(
                (Path(tmp) / "work/parsed-prefabs/Coral.json").exists()
            )
            # Diagnostics name the failure shape, not just the count:
            # bundle found, fresh retry attempted, dumps unusable.
            report = json.loads(
                (
                    Path(tmp)
                    / "work/prefab-unresolved-diagnostics.json"
                ).read_text(encoding="utf-8")
            )
            self.assertEqual(report["bundles_found"], 1)
            # All three fresh-export shapes are attempted before a
            # scenery bundle is recorded unresolved.
            self.assertEqual(report["fresh_retry_attempted"], 3)
            self.assertEqual(report["reasons"]["fresh:unusable-dump"], 1)
            self.assertEqual(
                report["reasons"]["fresh-load-all:unusable-dump"], 1
            )
            sample = report["samples"][0]
            self.assertEqual(
                sample["bundle"],
                "coral_reef_purple_mushrooms_01_01.prefab_x.bundle",
            )
            self.assertEqual(
                sample["attempts"][-1]["shape"]["exported_files"], 0
            )

    def test_incomplete_existing_dump_is_fallback(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dump = root / "existing/authored_plant"
            dump.mkdir(parents=True)
            # MonoBehaviour-only: not complete, but the TechTag still
            # resolves the prefab root and its scalars.
            (dump / "assets.xml").write_text(
                "<Assets>"
                "<Asset><Name>TechTag</Name><Type>MonoBehaviour</Type>"
                "<PathID>2</PathID><Source>CAB-plant</Source></Asset>"
                "<Asset><Name>Eatable</Name><Type>MonoBehaviour</Type>"
                "<PathID>3</PathID><Source>CAB-plant</Source></Asset>"
                "</Assets>",
                encoding="utf-8",
            )
            (dump / "2.txt").write_text(
                "MonoBehaviour Base\n"
                "\tPPtr<GameObject> m_GameObject\n"
                "\t\tint m_FileID = 0\n"
                "\t\tSInt64 m_PathID = 1\n"
                "\tSInt32 type = 9\n",
                encoding="utf-8",
            )
            (dump / "3.txt").write_text(
                "MonoBehaviour Base\n\tfloat foodValue = 20\n",
                encoding="utf-8",
            )
            result = self.run_extract(
                root,
                [("authored_plant", "TreeType")],
                existing=root / "existing",
            )
            data = result["by_tech"]["TreeType"]
            self.assertEqual(data["scalars"]["Eatable"]["foodValue"], 20)
            self.assertNotIn("unresolved_prefabs", data)

    def test_shared_stem_across_tech_types(self):
        # One prefab serving two TechTypes shares its dump folder;
        # both must resolve despite the folder being deleted after use.
        def complete_dump(destination):
            (destination / "assets.xml").write_text(
                "<Assets>"
                "<Asset><Name>shared_plant</Name><Type>GameObject</Type>"
                "<PathID>1</PathID><Source>CAB-plant</Source></Asset>"
                "<Asset><Name>Eatable</Name><Type>MonoBehaviour</Type>"
                "<PathID>2</PathID><Source>CAB-plant</Source></Asset>"
                "</Assets>",
                encoding="utf-8",
            )
            (destination / "1.txt").write_text(
                "GameObject Base\n", encoding="utf-8"
            )
            (destination / "2.txt").write_text(
                "MonoBehaviour Base\n\tfloat foodValue = 20\n",
                encoding="utf-8",
            )

        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_extract(
                Path(tmp),
                [("shared_plant", "TreeType"), ("shared_plant", "BushType")],
                export_behaviour=complete_dump,
            )
            for tech in ("TreeType", "BushType"):
                data = result["by_tech"][tech]
                self.assertEqual(data["scalars"]["Eatable"]["foodValue"], 20)
                self.assertNotIn("unresolved_prefabs", data)

    def test_fresh_retry_escalates_to_load_all(self):
        # A type-filtered non-load-all dump can be empty for a
        # bundle whose components live in dependencies; the retry
        # must escalate export shapes instead of recording every
        # such prefab unresolved.
        def behaviour(destination):
            if destination.name != "dump-fresh-load-all":
                return
            (destination / "assets.xml").write_text(
                "<Assets>"
                "<Asset><Name>authored_plant</Name><Type>GameObject</Type>"
                "<PathID>1</PathID><Source>CAB-plant</Source></Asset>"
                "<Asset><Name>Eatable</Name><Type>MonoBehaviour</Type>"
                "<PathID>2</PathID><Source>CAB-plant</Source></Asset>"
                "</Assets>",
                encoding="utf-8",
            )
            (destination / "1.txt").write_text(
                "GameObject Base\n", encoding="utf-8"
            )
            (destination / "2.txt").write_text(
                "MonoBehaviour Base\n\tfloat foodValue = 20\n",
                encoding="utf-8",
            )

        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_extract(
                Path(tmp),
                [("authored_plant", "TreeType")],
                export_behaviour=behaviour,
            )
            data = result["by_tech"]["TreeType"]
            self.assertEqual(data["scalars"]["Eatable"]["foodValue"], 20)
            self.assertNotIn("unresolved_prefabs", data)

    def test_dump_usable_rejects_missing_and_corrupt_index(self):
        with tempfile.TemporaryDirectory() as tmp:
            dump = Path(tmp)
            self.assertFalse(dump_usable(dump))
            (dump / "assets.xml").write_text("<Assets><Asset>", encoding="utf-8")
            self.assertFalse(dump_usable(dump))
            (dump / "assets.xml").write_text("<Assets></Assets>", encoding="utf-8")
            self.assertFalse(dump_usable(dump))
            self.assertFalse(dump_complete(dump))
            # Listed assets with no exported files parse to empty
            # scalars; that is unusable, not a successful dump.
            (dump / "assets.xml").write_text(
                "<Assets><Asset><Name>Eatable</Name>"
                "<Type>MonoBehaviour</Type><PathID>2</PathID>"
                "<Source>CAB-plant</Source></Asset></Assets>",
                encoding="utf-8",
            )
            self.assertFalse(dump_usable(dump))
            (dump / "2.txt").write_text("MonoBehaviour Base\n", encoding="utf-8")
            self.assertTrue(dump_usable(dump))


class ResolutionRobustnessTests(unittest.TestCase):
    """668 unresolved prefabs / foods=0: resolution must not depend on
    one dump naming/source shape or on the first complete-looking
    retained dump (which a parallel stage may be replacing)."""

    def dump(self, root, rows, files, extra=""):
        root.mkdir(parents=True, exist_ok=True)
        (root / "assets.xml").write_text(
            "<Assets>" + "".join(rows) + "</Assets>" + extra,
            encoding="utf-8",
        )
        for name, text in files.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        return root

    def row(self, name, kind, ident, source, container=None):
        box = f"<Container>{container}</Container>" if container else ""
        return (
            f"<Asset><Name>{name}</Name><Type>{kind}</Type>"
            f"<PathID>{ident}</PathID><Source>{source}</Source>{box}</Asset>"
        )

    def test_class_id_resolves_across_sources(self):
        with tempfile.TemporaryDirectory() as tmp:
            dump = self.dump(
                Path(tmp),
                [
                    self.row("Other", "GameObject", 1, "CAB-other"),
                    self.row("PrefabIdentifier", "MonoBehaviour", 2, "CAB-plant"),
                    self.row("Eatable", "MonoBehaviour", 3, "CAB-plant"),
                    self.row("Eatable", "MonoBehaviour", 4, "CAB-other"),
                ],
                {
                    "2.txt": (
                        "MonoBehaviour Base\n"
                        "\tPPtr<GameObject> m_GameObject\n"
                        "\t\tint m_FileID = 0\n"
                        "\t\tSInt64 m_PathID = 7\n"
                        '\tstring classId = "abc-123"\n'
                    ),
                    "3.txt": "MonoBehaviour Base\n\tfloat foodValue = 20\n",
                    "4.txt": "MonoBehaviour Base\n\tfloat foodValue = 99\n",
                },
            )
            _s, scalars, _d = read_components(
                dump, "TreeType", 9, prefab_name="authored_plant",
                class_id="abc-123",
            )
            self.assertEqual(scalars["Eatable"]["foodValue"], 20)

    def test_container_and_single_source_and_naming_variants(self):
        with tempfile.TemporaryDirectory() as tmp:
            dump = self.dump(
                Path(tmp),
                [
                    self.row(
                        "RenamedRoot", "GameObject", 1, "CAB-plant",
                        container="World/authored_plant.prefab",
                    ),
                    self.row("Eatable", "MonoBehaviour", 2, "CAB-plant"),
                ],
                {
                    "CAB-plant/RenamedRoot_1.txt": "GameObject Base\n",
                    "CAB-plant/Eatable_2.txt": (
                        "MonoBehaviour Base\n\tfloat foodValue = 20\n"
                    ),
                },
            )
            (dump / "primary-source").write_text(
                "CAB-plant\n", encoding="utf-8"
            )
            _s, scalars, _d = read_components(
                dump, "TreeType", 9, prefab_name="authored_plant"
            )
            self.assertEqual(scalars["Eatable"]["foodValue"], 20)

    def test_untyped_fields_and_lowercase_types_resolve(self):
        with tempfile.TemporaryDirectory() as tmp:
            dump = self.dump(
                Path(tmp),
                [
                    self.row("authored_plant", "gameObject", 1, "CAB-plant"),
                    self.row("Eatable", "monoBehaviour", 2, "CAB-plant"),
                ],
                {
                    "1.txt": "GameObject Base\n",
                    "2.txt": "MonoBehaviour Base\n\tfoodValue = 20\n",
                },
            )
            _s, scalars, _d = read_components(
                dump, "TreeType", 9, prefab_name="authored_plant"
            )
            self.assertEqual(scalars["Eatable"]["foodValue"], 20)

    def test_dump_complete_requires_component_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            dump = self.dump(
                Path(tmp),
                [
                    self.row("authored_plant", "GameObject", 1, "CAB-plant"),
                    self.row("Eatable", "MonoBehaviour", 2, "CAB-plant"),
                ],
                {"1.txt": "GameObject Base\n"},
            )
            # Partially materialised: list + GameObject, no components.
            self.assertFalse(dump_complete(dump))
            (dump / "2.txt").write_text(
                "MonoBehaviour Base\n\tfloat foodValue = 20\n",
                encoding="utf-8",
            )
            self.assertTrue(dump_complete(dump))


if __name__ == "__main__":
    unittest.main()
