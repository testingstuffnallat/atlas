"""Intermediates selection, per-script status, verbose events and
delete marking.

Script modules are faked (as in test_format_v2) so the orchestrator
and registry contracts are exercised without game data: a plan may
name intermediates alone or alongside sections/artifacts, every node
of every import records script status, verbose plans emit detailed
node/script-status events, and delete plans mark scripts
not-imported with transitive dependents stale.
"""

import io
import json
import sys
import tempfile
import threading
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))

import orchestrator
from lib import dataset
from lib.registry import Registry

CONTRACT_FIELDS = {
    "state", "node", "kind", "section", "intermediate", "bytes",
    "files", "started_unix", "completed_unix", "duration_seconds",
    "code_fingerprint", "depends_on", "external_depends_on",
    "message", "detail", "game_id", "source_fingerprint",
    "stale_reason",
}


class IntermediatesSelectionTests(unittest.TestCase):
    def setUp(self):
        self.registry = Registry()

    def test_intermediates_only_expands_and_plans_prerequisites(self):
        expanded = self.registry.expand_selection(
            {"intermediates": ["techdata", "techdata"]}, "subnautica"
        )
        self.assertEqual(expanded["sections"], [])
        self.assertEqual(expanded["artifacts"], [])
        self.assertEqual(expanded["intermediates"], ["techdata"])
        nodes = self.registry.script_plan(expanded)
        self.assertEqual(
            [node["id"] for node in nodes],
            ["intermediate:asset-exports", "intermediate:techdata"],
        )
        self.assertTrue(all(node["kind"] == "intermediate" for node in nodes))
        estimate = self.registry.estimate(expanded)
        self.assertGreater(estimate["seconds"], 0)

    def test_intermediates_plus_sections_and_artifacts(self):
        expanded = self.registry.expand_selection(
            {
                "sections": ["recipes"],
                "artifacts": [{"kind": "palette", "id": "palette"}],
                "intermediates": ["model-cache", "techdata"],
            },
            "subnautica",
        )
        self.assertEqual(expanded["intermediates"], ["model-cache", "techdata"])
        nodes = {node["id"]: node for node in self.registry.script_plan(expanded)}
        self.assertIn("section:recipes", nodes)
        self.assertIn("artifact:palette:palette", nodes)
        self.assertIn("intermediate:model-cache", nodes)
        # techdata is already a recipes prerequisite: one node only.
        self.assertEqual(
            [key for key in nodes if key == "intermediate:techdata"],
            ["intermediate:techdata"],
        )

    def test_unknown_intermediate_fails_closed(self):
        for selection in (
            {"intermediates": ["nope"]},
            {"intermediates": [42]},
            {"intermediates": "techdata"},
            {"sections": ["recipes"], "intermediates": ["nope"]},
        ):
            with self.subTest(selection=selection):
                with self.assertRaisesRegex(ValueError, "Unknown import intermediate"):
                    self.registry.expand_selection(selection, "subnautica")
        with self.assertRaisesRegex(ValueError, "Unknown import intermediate"):
            self.registry.script_plan(
                {"sections": [], "artifacts": [], "intermediates": ["nope"]}
            )

    def test_terrain_stream_intermediate_gets_source_node(self):
        expanded = self.registry.expand_selection(
            {"intermediates": ["terrain-stream"]}, "subnautica"
        )
        nodes = {node["id"]: node for node in self.registry.script_plan(expanded)}
        stream = nodes["intermediate:terrain-stream:full"]
        self.assertEqual(stream["source"], "full")
        self.assertEqual(stream["artifacts"], [])
        self.assertEqual(
            stream["code_fingerprint"],
            self.registry.code_fingerprint("prepare_terrain_stream"),
        )
        # Grid plans carry code fingerprints for stream and caves too.
        grid = self.registry.expand_selection(
            {"artifacts": [{"kind": "grids", "id": "full-1m"}]}, "subnautica"
        )
        grid_nodes = {
            node["id"]: node for node in self.registry.script_plan(grid)
        }
        self.assertTrue(
            grid_nodes["artifact:small-caves:full-1m"]["code_fingerprint"]
        )
        self.assertTrue(
            grid_nodes["intermediate:terrain-stream:full"]["code_fingerprint"]
        )


class ScriptStatusImportTests(unittest.TestCase):
    def setUp(self):
        self.registry = Registry()
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "data"
        self.root.mkdir()
        dataset.ensure_root_manifest(self.root, "subnautica", "fp", "/game")

    def plan(self, **extra):
        return {
            "game_id": "subnautica",
            "game": "/game",
            "output": str(self.root),
            "scratch": str(Path(self.tmp.name) / "scratch"),
            "source_fingerprint": "fp",
            **extra,
        }

    def status_path(self, plan=None):
        plan = plan or self.plan()
        return orchestrator._script_status_file(plan, self.root)

    def read_status(self, plan=None):
        return json.loads(self.status_path(plan).read_text(encoding="utf-8"))

    def fake_scripts(self, failing=()):
        registry = self.registry

        def module(script_id):
            def run(context, node):
                if node["id"] in failing:
                    raise RuntimeError(node["id"] + " boom")
                if node["kind"] == "section":
                    staging = context.staging(node["id"])
                    for name in registry.sections[node["section"]]["files"]:
                        target = staging / name
                        if "." not in Path(name).name:
                            target.mkdir(parents=True)
                            (target / "data.bin").write_bytes(b"x")
                        else:
                            target.write_bytes(name.encode())
                    return staging
                folder = context.intermediate_dir(
                    node.get("intermediate") or node["id"].replace(":", "-")
                )
                (folder / "evidence.bin").write_bytes(b"evidence")
                return folder

            return SimpleNamespace(run=run)

        return module

    def run_import(self, plan, failing=()):
        out = io.StringIO()
        fake_importer = SimpleNamespace(
            verify_source_unchanged=lambda: None,
            set_progress_sink=lambda node_id, sink: None,
            clear_progress_sink=lambda: None,
        )
        with patch.object(orchestrator, "_script_module",
                          self.fake_scripts(failing)), \
                patch("lib.context.ImportContext.copy_to_build_data",
                      lambda self, staging, names: None), \
                patch("lib.context.ImportContext._make_importer",
                      lambda self: fake_importer), \
                redirect_stdout(out):
            result = orchestrator.run_import(plan, self.registry)
        events = []
        for line in out.getvalue().splitlines():
            try:
                events.append(json.loads(line))
            except ValueError:
                pass
        return result, events, out.getvalue()

    def test_intermediates_only_import_records_every_node(self):
        plan = self.plan(intermediates=["techdata"])
        result, events, _ = self.run_import(plan)
        self.assertEqual(result["sections"], [])
        self.assertEqual(result["intermediates"], ["techdata"])
        self.assertEqual(result["failed_sections"], [])
        # Default status file sits beside the default failure file.
        self.assertEqual(
            self.status_path(plan),
            Path(self.tmp.name) / "import-script-status.json",
        )
        document = self.read_status(plan)
        self.assertEqual(document["format_version"], 1)
        scripts = document["scripts"]
        self.assertEqual(set(scripts), {"prepare_asset_exports", "prepare_techdata"})
        for script_id, record in scripts.items():
            self.assertTrue(CONTRACT_FIELDS <= set(record), script_id)
            self.assertEqual(record["state"], "imported")
            self.assertEqual(record["kind"], "intermediate")
            self.assertEqual(record["game_id"], "subnautica")
            self.assertEqual(record["source_fingerprint"], "fp")
            self.assertEqual(
                record["code_fingerprint"],
                self.registry.code_fingerprint(script_id),
            )
            self.assertIsNotNone(record["started_unix"])
            self.assertIsNotNone(record["completed_unix"])
            self.assertGreaterEqual(record["duration_seconds"], 0)
            self.assertEqual(record["bytes"], len(b"evidence"))
            self.assertEqual(record["files"], 1)
            self.assertIsNone(record["stale_reason"])
            self.assertIn(record["node"], record["nodes"])
        self.assertEqual(
            scripts["prepare_techdata"]["depends_on"],
            ["intermediate:asset-exports"],
        )
        self.assertEqual(
            scripts["prepare_techdata"]["depends_on_scripts"],
            ["prepare_asset_exports"],
        )
        # Non-verbose: no verbose events, status file still written.
        kinds = {event.get("event") for event in events}
        self.assertNotIn("node-start", kinds)
        self.assertNotIn("node-finish", kinds)
        self.assertNotIn("script-status", kinds)
        job_plan = next(e for e in events if e.get("event") == "job-plan")
        self.assertNotIn("nodes", job_plan)
        self.assertEqual(job_plan["intermediates"], ["techdata"])

    def test_status_file_beside_custom_failure_file_and_custom_path(self):
        failure_file = Path(self.tmp.name) / "elsewhere" / "failures.json"
        plan = self.plan(
            intermediates=["schema-evidence"],
            failure_file=str(failure_file),
        )
        self.run_import(plan)
        self.assertTrue(
            (failure_file.parent / "import-script-status.json").is_file()
        )
        custom = Path(self.tmp.name) / "custom-status.json"
        plan = self.plan(
            intermediates=["schema-evidence"],
            script_status_file=str(custom),
        )
        self.run_import(plan)
        document = json.loads(custom.read_text(encoding="utf-8"))
        self.assertIn("prepare_schema_evidence", document["scripts"])

    def test_section_import_records_sections_and_intermediates(self):
        plan = self.plan(sections=["recipes"])
        result, _, _ = self.run_import(plan)
        self.assertEqual(result["failed_sections"], [])
        scripts = self.read_status(plan)["scripts"]
        self.assertEqual(
            set(scripts),
            {
                "prepare_asset_exports", "prepare_schema_evidence",
                "prepare_techdata", "extract_recipes",
            },
        )
        recipes = scripts["extract_recipes"]
        self.assertEqual(recipes["state"], "imported")
        self.assertEqual(recipes["section"], "recipes")
        self.assertEqual(recipes["node"], "section:recipes")
        # Published output measured (section files + section.json).
        self.assertGreaterEqual(recipes["files"], 2)
        self.assertGreater(recipes["bytes"], 0)
        self.assertEqual(
            Path(recipes["output_path"]).parts[-2:], ("sections", "recipes")
        )
        self.assertEqual(
            set(recipes["depends_on"]),
            {"intermediate:techdata", "intermediate:schema-evidence"},
        )

    def test_failed_and_dependency_failed_states(self):
        plan = self.plan(sections=["icons"])
        result, _, _ = self.run_import(plan, failing={"section:recipes"})
        self.assertEqual(sorted(result["failed_sections"]), ["icons", "recipes"])
        scripts = self.read_status(plan)["scripts"]
        self.assertEqual(scripts["extract_recipes"]["state"], "failed")
        self.assertIn("boom", scripts["extract_recipes"]["message"])
        self.assertIn("boom", scripts["extract_recipes"]["detail"])
        icons = scripts["extract_icons"]
        self.assertEqual(icons["state"], "dependency-failed")
        self.assertIsNone(icons["started_unix"])
        self.assertIsNone(icons["bytes"])
        self.assertEqual(icons["files"], 0)
        self.assertIn("never ran", icons["detail"])

    def test_intermediates_only_failure_is_reported(self):
        plan = self.plan(intermediates=["techdata"])
        result, _, _ = self.run_import(
            plan, failing={"intermediate:techdata"}
        )
        self.assertEqual(result["failed_intermediates"], ["techdata"])
        self.assertEqual(result["failed_nodes"], ["intermediate:techdata"])
        self.assertEqual(
            [item["kind"] for item in result["failure_summary"]["failed_items"]],
            ["intermediate"],
        )
        scripts = self.read_status(plan)["scripts"]
        self.assertEqual(scripts["prepare_techdata"]["state"], "failed")
        self.assertEqual(scripts["prepare_asset_exports"]["state"], "imported")

    def test_cancelled_state(self):
        cancel = Path(self.tmp.name) / "cancel"
        cancel.write_text("cancel")
        plan = self.plan(
            intermediates=["techdata"], cancel_file=str(cancel)
        )
        result, _, _ = self.run_import(plan)
        self.assertTrue(result["cancelled"])
        scripts = self.read_status(plan)["scripts"]
        self.assertTrue(scripts)
        self.assertTrue(
            all(record["state"] == "cancelled" for record in scripts.values())
        )

    def test_corrupt_status_file_is_backed_up_not_fatal(self):
        plan = self.plan(intermediates=["schema-evidence"])
        path = self.status_path(plan)
        path.write_text("{not json", encoding="utf-8")
        result, events, raw = self.run_import(plan)
        self.assertEqual(result["failed_sections"], [])
        backups = list(Path(self.tmp.name).glob("import-script-status.json.corrupt-*"))
        self.assertEqual(len(backups), 1)
        self.assertEqual(backups[0].read_text(encoding="utf-8"), "{not json")
        self.assertIn("WARNING", raw)
        self.assertTrue(any(
            event.get("event") == "warning" for event in events
        ))
        document = self.read_status(plan)
        self.assertIn("prepare_schema_evidence", document["scripts"])

    def test_verbose_events_carry_full_node_detail(self):
        plan = self.plan(intermediates=["techdata"], verbose=True)
        result, events, _ = self.run_import(plan)
        job_plan = next(e for e in events if e.get("event") == "job-plan")
        self.assertTrue(job_plan["verbose"])
        self.assertEqual(
            {node["id"] for node in job_plan["nodes"]},
            {"intermediate:asset-exports", "intermediate:techdata"},
        )
        starts = [e for e in events if e.get("event") == "node-start"]
        finishes = [e for e in events if e.get("event") == "node-finish"]
        statuses = [e for e in events if e.get("event") == "script-status"]
        self.assertEqual(len(starts), 2)
        self.assertEqual(len(finishes), 2)
        self.assertEqual(len(statuses), 2)
        techdata_start = next(
            e for e in starts if e["node"] == "intermediate:techdata"
        )
        self.assertEqual(techdata_start["script"], "prepare_techdata")
        self.assertEqual(
            techdata_start["depends_on"], ["intermediate:asset-exports"]
        )
        self.assertTrue(techdata_start["resource"])
        self.assertTrue(techdata_start["code_fingerprint"])
        self.assertEqual(techdata_start["source_fingerprint"], "fp")
        self.assertIn("script_status_file", techdata_start["paths"])
        self.assertEqual(
            techdata_start["node_dict"]["id"], "intermediate:techdata"
        )
        techdata_finish = next(
            e for e in finishes if e["node"] == "intermediate:techdata"
        )
        self.assertEqual(techdata_finish["state"], "imported")
        self.assertIsNotNone(techdata_finish["started_unix"])
        self.assertIsNotNone(techdata_finish["completed_unix"])
        self.assertEqual(techdata_finish["bytes"], len(b"evidence"))
        self.assertTrue(
            all(e["record"]["state"] == "imported" for e in statuses)
        )
        self.assertEqual(result["failed_intermediates"], [])
        self.assertIn("script_status_file", result)

    def test_artifact_import_records_artifact_node(self):
        def fake_publish(context, node, staging):
            destination = orchestrator._artifact_destination(
                context.output, node["artifact"]
            )
            destination.mkdir(parents=True, exist_ok=True)
            (destination / "palette.bin").write_bytes(b"palette-bytes")

        plan = self.plan(artifacts=[{"kind": "palette", "id": "palette"}])
        out = io.StringIO()
        fake_importer = SimpleNamespace(
            verify_source_unchanged=lambda: None,
            set_progress_sink=lambda node_id, sink: None,
            clear_progress_sink=lambda: None,
        )
        with patch.object(orchestrator, "_script_module",
                          self.fake_scripts()), \
                patch.object(orchestrator, "_publish_artifact", fake_publish), \
                patch("lib.context.ImportContext.copy_to_build_data",
                      lambda self, staging, names: None), \
                patch("lib.context.ImportContext._make_importer",
                      lambda self: fake_importer), \
                redirect_stdout(out):
            result = orchestrator.run_import(plan, self.registry)
        self.assertEqual(result["failed_artifacts"], [])
        palette = self.read_status(plan)["scripts"]["extract_palette"]
        self.assertEqual(palette["state"], "imported")
        self.assertEqual(palette["kind"], "artifact")
        self.assertEqual(palette["artifact"], {"kind": "palette", "id": "palette"})
        self.assertEqual(palette["bytes"], len(b"palette-bytes"))
        self.assertEqual(
            Path(palette["output_path"]).parts[-2:], ("map-artifacts", "palette")
        )

    def test_intermediates_only_import_leaves_legacy_dataset_untouched(self):
        legacy = Path(self.tmp.name) / "legacy"
        legacy.mkdir()
        (legacy / "recipes.json").write_text("old")
        (legacy / "manifest.json").write_text(
            json.dumps({"format_version": 1}))
        plan = self.plan(
            output=str(legacy), intermediates=["schema-evidence"]
        )
        result, _, _ = self.run_import(plan)
        self.assertEqual(result["failed_sections"], [])
        self.assertEqual((legacy / "recipes.json").read_text(), "old")
        self.assertEqual(
            json.loads((legacy / "manifest.json").read_text()),
            {"format_version": 1},
        )
        self.assertEqual(
            [p.name for p in Path(self.tmp.name).glob("legacy.v2-*")], []
        )
        scripts = self.read_status(plan)["scripts"]
        self.assertEqual(
            scripts["prepare_schema_evidence"]["state"], "imported"
        )

    def test_main_reports_intermediates_only_failure(self):
        out = io.StringIO()
        fake_result = {
            "failed_sections": [],
            "failed_artifacts": [],
            "failed_intermediates": ["techdata"],
            "failed_nodes": ["intermediate:techdata"],
            "cancelled": False,
            "errors": {"intermediate:techdata": "boom"},
            "failure_summary": {
                "title": "Import Failed",
                "failed_items": [{"label": "Technology Data",
                                  "kind": "intermediate"}],
                "root_causes": [],
            },
        }
        with patch.object(orchestrator, "run_import",
                          lambda plan, registry: fake_result), \
                redirect_stdout(out):
            code = orchestrator.main(
                ["--plan", json.dumps(self.plan(intermediates=["techdata"]))]
            )
        self.assertEqual(code, 1)
        self.assertIn("Import Failed", out.getvalue())

    def test_merge_preserves_other_scripts_and_nodes(self):
        plan = self.plan()
        record = orchestrator._synthesized_status_record(
            self.registry, "build_grid", "imported",
            game_id="subnautica", message="Imported",
        )
        record.update(node="artifact:grids:full-1m", bytes=10, files=2)
        orchestrator._record_script_status(plan, self.root, [record])
        second = dict(record, node="artifact:grids:full-2m", bytes=20)
        orchestrator._record_script_status(plan, self.root, [second])
        other = orchestrator._synthesized_status_record(
            self.registry, "extract_recipes", "imported",
            game_id="subnautica", message="Imported",
        )
        orchestrator._record_script_status(plan, self.root, [other])
        scripts = self.read_status(plan)["scripts"]
        self.assertEqual(set(scripts), {"build_grid", "extract_recipes"})
        self.assertEqual(
            set(scripts["build_grid"]["nodes"]),
            {"artifact:grids:full-1m", "artifact:grids:full-2m"},
        )
        self.assertEqual(scripts["build_grid"]["bytes"], 20)

    def test_concurrent_status_recording_is_thread_safe(self):
        plan = self.plan()
        script_ids = list(self.registry.scripts)[:16]

        def record(script_id):
            orchestrator._record_script_status(
                plan,
                self.root,
                [
                    orchestrator._synthesized_status_record(
                        self.registry, script_id, "imported",
                        game_id="subnautica", message="Imported",
                    )
                ],
            )

        threads = [
            threading.Thread(target=record, args=(script_id,))
            for script_id in script_ids
        ]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        scripts = self.read_status(plan)["scripts"]
        self.assertEqual(set(scripts), set(script_ids))


class ScriptStatusDeleteTests(unittest.TestCase):
    def setUp(self):
        self.registry = Registry()
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "data"
        self.root.mkdir()
        dataset.ensure_root_manifest(self.root, "subnautica", "fp", "/game")

    def plan(self, **extra):
        return {
            "game_id": "subnautica",
            "game": "/game",
            "output": str(self.root),
            "scratch": str(Path(self.tmp.name) / "scratch"),
            "source_fingerprint": "fp",
            **extra,
        }

    def seed_status(self, script_ids, state="imported"):
        records = []
        for script_id in script_ids:
            record = orchestrator._synthesized_status_record(
                self.registry, script_id, state,
                game_id="subnautica", message="Imported",
                source_fingerprint="fp",
            )
            record.update(bytes=123, files=4)
            records.append(record)
        orchestrator._record_script_status(self.plan(), self.root, records)

    def read_status(self):
        path = orchestrator._script_status_file(self.plan(), self.root)
        return json.loads(path.read_text(encoding="utf-8"))["scripts"]

    def publish(self, key):
        section = self.registry.sections[key]
        staging = Path(tempfile.mkdtemp(dir=self.tmp.name))
        for name in section["files"]:
            target = staging / name
            if "." not in Path(name).name:
                target.mkdir(parents=True)
                (target / "data.bin").write_bytes(b"dir")
            else:
                target.write_bytes(name.encode())
        dataset.publish_section(
            self.root, section, staging, game_id="subnautica",
            source_fingerprint="fp", script_id=section["script"],
            fingerprint="script-" + key,
            code_fingerprint=self.registry.code_fingerprint(section["script"]),
        )

    def run_delete(self, plan):
        out = io.StringIO()
        with redirect_stdout(out):
            result = orchestrator.run_delete(plan, self.registry)
        events = []
        for line in out.getvalue().splitlines():
            try:
                events.append(json.loads(line))
            except ValueError:
                pass
        return result, events

    def test_delete_scripts_marks_not_imported_and_dependents_stale(self):
        self.publish("recipes")
        dataset.compose_view(self.root, self.registry)
        self.seed_status(
            ["extract_recipes", "extract_icons", "extract_events"]
        )
        result, events = self.run_delete(
            self.plan(delete_scripts=["extract_recipes"])
        )
        # Section data is not deleted here; Rust handles that.
        self.assertTrue((self.root / "sections/recipes").exists())
        self.assertTrue((self.root / "recipes.json").exists())
        self.assertEqual(result["not_imported_scripts"], ["extract_recipes"])
        self.assertIn("extract_icons", result["stale_scripts"])
        scripts = self.read_status()
        recipes = scripts["extract_recipes"]
        self.assertEqual(recipes["state"], "not-imported")
        self.assertEqual(recipes["bytes"], 123)
        self.assertEqual(recipes["files"], 4)
        self.assertIsNone(recipes["stale_reason"])
        icons = scripts["extract_icons"]
        self.assertEqual(icons["state"], "stale")
        self.assertIn("extract_recipes", icons["stale_reason"])
        self.assertEqual(icons["bytes"], 123)
        # Unrelated script untouched.
        self.assertEqual(scripts["extract_events"]["state"], "imported")
        kinds = [event.get("event") for event in events]
        self.assertIn("script-status", kinds)
        self.assertIn("script-delete", kinds)

    def test_delete_intermediate_marks_transitive_dependents_stale(self):
        self.seed_status(
            ["prepare_techdata", "extract_recipes", "extract_icons",
             "decode_world"]
        )
        result, _ = self.run_delete(self.plan(intermediates=["techdata"]))
        self.assertEqual(result["not_imported_scripts"], ["prepare_techdata"])
        # recipes inputs techdata; icons requires recipes; world
        # decode inputs techdata.
        for script_id in ("extract_recipes", "extract_icons", "decode_world"):
            self.assertIn(script_id, result["stale_scripts"])
        scripts = self.read_status()
        self.assertEqual(scripts["prepare_techdata"]["state"], "not-imported")
        self.assertEqual(scripts["extract_icons"]["state"], "stale")
        self.assertIn("prepare_techdata", scripts["extract_icons"]["stale_reason"])

    def test_delete_without_previous_record_synthesizes_one(self):
        result, _ = self.run_delete(
            self.plan(delete_scripts=["build_mesh"])
        )
        scripts = self.read_status()
        mesh = scripts["build_mesh"]
        self.assertTrue(CONTRACT_FIELDS <= set(mesh))
        self.assertEqual(mesh["state"], "not-imported")
        self.assertIsNone(mesh["bytes"])
        self.assertEqual(mesh["files"], 0)
        # Mapping and Mesh Depth depend on the mesh artifact.
        self.assertIn("sample_mapping", result["stale_scripts"])
        self.assertIn("build_mesh_depth", result["stale_scripts"])
        self.assertEqual(scripts["sample_mapping"]["state"], "stale")

    def test_section_delete_marks_script_and_dependents(self):
        self.publish("recipes")
        self.publish("icons")
        dataset.compose_view(self.root, self.registry)
        self.seed_status(["extract_recipes", "extract_icons"])
        result, events = self.run_delete(self.plan(sections=["recipes"]))
        self.assertFalse((self.root / "sections/recipes").exists())
        self.assertTrue((self.root / "sections/icons").exists())
        self.assertEqual(result["not_imported_scripts"], ["extract_recipes"])
        self.assertIn("extract_icons", result["stale_scripts"])
        scripts = self.read_status()
        self.assertEqual(scripts["extract_recipes"]["state"], "not-imported")
        self.assertEqual(scripts["extract_icons"]["state"], "stale")
        self.assertTrue(any(
            event.get("event") == "script-status" for event in events
        ))

    def test_artifact_delete_marks_script_and_dependents(self):
        mesh = self.root / "map-artifacts/meshes/full-1m"
        mesh.mkdir(parents=True)
        (mesh / "artifact.json").write_text("{}")
        mapping = self.root / "map-artifacts/mappings/full-1m"
        mapping.mkdir(parents=True)
        (mapping / "artifact.json").write_text("{}")
        self.seed_status(["build_mesh", "sample_mapping", "build_mesh_depth"])
        result, _ = self.run_delete(
            self.plan(artifacts=[{"kind": "mesh", "id": "full-1m"}])
        )
        self.assertFalse(mesh.exists())
        # Dependent artifact data is kept; only its script goes stale.
        self.assertTrue(mapping.exists())
        self.assertEqual(result["not_imported_scripts"], ["build_mesh"])
        scripts = self.read_status()
        self.assertEqual(scripts["build_mesh"]["state"], "not-imported")
        self.assertEqual(scripts["sample_mapping"]["state"], "stale")
        self.assertEqual(scripts["build_mesh_depth"]["state"], "stale")

    def test_unknown_delete_script_fails_closed(self):
        self.seed_status(["extract_recipes"])
        before = self.read_status()
        with redirect_stdout(io.StringIO()):
            with self.assertRaisesRegex(ValueError, "Unknown import script"):
                orchestrator.run_delete(
                    self.plan(delete_scripts=["nope"]), self.registry
                )
            with self.assertRaisesRegex(ValueError, "Unknown import intermediate"):
                orchestrator.run_delete(
                    self.plan(intermediates=["nope"]), self.registry
                )
        self.assertEqual(self.read_status(), before)

    def test_empty_delete_is_rejected(self):
        with redirect_stdout(io.StringIO()):
            with self.assertRaisesRegex(ValueError, "at least one"):
                orchestrator.run_delete(self.plan(), self.registry)


if __name__ == "__main__":
    unittest.main()
