"""Format-v2 pipeline tests: registry, dataset and orchestrator.

These replace the legacy setup/addon/profile/manage-data tests.  The
registry is the one catalogue, a plan names exact sections/artifacts,
and publishing is per-section into ``sections/<key>/`` with a composed
flat view.  No game data or extractor tools are needed: script modules
are faked where the orchestrator itself is under test.
"""

import copy
import io
import json
import struct
import sys
import tempfile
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

TOOLS = [
    "blueprint-rules",
    "scanner-rules",
    "temperature-rules",
    "fuel-power-rules",
    "command-rules",
    "food-rules",
    "garden-rules",
    "renewable-rules",
]
MAP_SECTIONS = [
    "world",
    "item-data",
    "sites",
    "lifepod",
    "aurora-shape",
    "aurora-hazards",
    "sea-treader",
    "vehicle-bay",
]


class RegistryExpansionTests(unittest.TestCase):
    def setUp(self):
        self.registry = Registry()

    def test_registry_shape_has_no_legacy_sections(self):
        keys = [row["key"] for row in self.registry.data["sections"]]
        self.assertEqual(len(keys), 34)
        for legacy in ("terrain", "mesh3d", "terrain-colours", "planning",
                       "field-guide", "base-planner", "map", "crafting"):
            self.assertNotIn(legacy, keys)
        for split in ("aurora-shape", "aurora-hazards", "builder-catalogue",
                      "placement-rules", "builder-models"):
            self.assertIn(split, keys)

    def test_tools_checkbox_is_exactly_eight_sections(self):
        expanded = self.registry.expand_selection(
            {"checkboxes": ["tools"]}, "subnautica"
        )
        self.assertEqual(expanded["sections"], TOOLS)
        self.assertEqual(expanded["artifacts"], [])
        nodes = self.registry.script_plan(expanded)
        planned = [n["section"] for n in nodes if n["kind"] == "section"]
        # Prerequisites are intermediates, never sibling sections.
        self.assertEqual(sorted(planned), sorted(TOOLS))
        intermediates = [n["id"] for n in nodes if n["kind"] == "intermediate"]
        self.assertEqual(len(intermediates), len(set(intermediates)))

    def test_map_textures_is_palette_only(self):
        expanded = self.registry.expand_selection(
            {"checkboxes": ["map-textures"]}, "subnautica"
        )
        self.assertEqual(expanded["sections"], [])
        self.assertEqual(
            expanded["artifacts"], [{"kind": "palette", "id": "palette"}]
        )
        nodes = self.registry.script_plan(expanded)
        artifacts = [n["id"] for n in nodes if n["kind"] == "artifact"]
        self.assertEqual(artifacts, ["artifact:palette:palette"])

    def test_declared_requires_are_the_only_section_pull_in(self):
        expanded = self.registry.expand_selection(
            {"sections": ["icons"]}, "subnautica"
        )
        self.assertEqual(expanded["sections"], ["icons", "recipes"])
        expanded = self.registry.expand_selection(
            {"sections": ["recipes"]}, "subnautica"
        )
        self.assertEqual(expanded["sections"], ["recipes"])

    def test_basic_presets(self):
        low = self.registry.expand_selection(
            {"basic_preset": "low"}, "subnautica"
        )
        self.assertEqual(low["sections"], MAP_SECTIONS)
        self.assertEqual(
            low["artifacts"],
            [{"kind": "grids", "id": "mini2-4m"},
             {"kind": "mesh", "id": "mini2-4m"}],
        )
        standard = self.registry.expand_selection(
            {"basic_preset": "standard"}, "subnautica"
        )
        self.assertEqual(standard["sections"], MAP_SECTIONS)
        self.assertIn({"kind": "mapping", "id": "full-1m"},
                      standard["artifacts"])
        ultra = self.registry.expand_selection(
            {"basic_preset": "ultra",
             "basic_cards": {"crafting": True, "tools": False}},
            "subnautica",
        )
        self.assertEqual(ultra["sections"], MAP_SECTIONS + ["recipes", "icons"])
        self.assertIn({"kind": "mesh", "id": "full-quarter"}, ultra["artifacts"])
        self.assertIn({"kind": "grids", "id": "full-1m"}, ultra["artifacts"])

    def test_below_zero_has_no_mini2_or_subnautica_only_sections(self):
        for preset in ("low", "standard", "ultra"):
            expanded = self.registry.expand_selection(
                {"basic_preset": preset}, "below-zero"
            )
            self.assertEqual(
                expanded["sections"], ["world", "item-data", "sites"], preset
            )
            self.assertTrue(
                all(not a["id"].startswith("mini2")
                    for a in expanded["artifacts"]),
                preset,
            )
        overlays = self.registry.expand_selection(
            {"checkboxes": ["map-overlays"]}, "below-zero"
        )
        self.assertEqual(overlays["sections"], [])
        unfinished = self.registry.expand_selection(
            {"checkboxes": ["unfinished"]}, "below-zero"
        )
        self.assertEqual(
            unfinished["sections"], ["alien-arch-links", "fragment-models"]
        )
        with self.assertRaisesRegex(ValueError, "not available for below-zero"):
            self.registry.expand_selection({"sections": ["lifepod"]}, "below-zero")
        with self.assertRaisesRegex(ValueError, "Mini2 Scanner"):
            self.registry.expand_selection(
                {"artifacts": [{"kind": "mesh", "id": "mini2-1m"}]},
                "below-zero",
            )

    def test_mini2_mapping_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "Mini2 Texture Mapping"):
            self.registry.expand_selection(
                {"artifacts": [{"kind": "mapping", "id": "mini2-1m"}]},
                "subnautica",
            )

    def test_unknown_ids_fail_closed(self):
        for selection in (
            {"sections": ["terrain"]},
            {"sections": ["planning"]},
            {"checkboxes": ["nope"]},
            {"basic_preset": "nope"},
            {"basic_preset": "low", "basic_cards": {"nope": True}},
            {"artifacts": [{"kind": "nope", "id": "full-1m"}]},
            {"artifacts": [{"kind": "mesh-depth", "id": "full-1m"}]},
        ):
            with self.subTest(selection=selection):
                with self.assertRaises(ValueError):
                    self.registry.expand_selection(selection, "subnautica")

    def test_mapping_and_mesh_depth_pull_in_their_inputs(self):
        expanded = self.registry.expand_selection(
            {"artifacts": [{"kind": "mapping", "id": "full-1m"}]}, "subnautica"
        )
        self.assertEqual(
            {(a["kind"], a["id"]) for a in expanded["artifacts"]},
            {("mapping", "full-1m"), ("mesh", "full-1m"),
             ("palette", "palette")},
        )
        nodes = {n["id"]: n for n in self.registry.script_plan(expanded)}
        self.assertIn("artifact:mesh:full-1m",
                      nodes["artifact:mapping:full-1m"]["depends_on"])
        self.assertIn("artifact:palette:palette",
                      nodes["artifact:mapping:full-1m"]["depends_on"])

        expanded = self.registry.expand_selection(
            {"artifacts": [{"kind": "mesh-depth", "id": "full-quarter",
                            "grid_id": "full-1m"}]},
            "subnautica",
        )
        nodes = {n["id"]: n for n in self.registry.script_plan(expanded)}
        depth = nodes["artifact:mesh-depth:full-quarter"]
        self.assertIn("artifact:mesh:full-quarter", depth["depends_on"])
        self.assertIn("artifact:grids:full-1m", depth["depends_on"])

    def test_grid_and_mesh_share_one_terrain_stream(self):
        expanded = self.registry.expand_selection(
            {"artifacts": [{"kind": "grids", "id": "full-1m"},
                           {"kind": "mesh", "id": "full-1m"}]},
            "subnautica",
        )
        nodes = {n["id"]: n for n in self.registry.script_plan(expanded)}
        streams = [key for key in nodes if "terrain-stream" in key]
        self.assertEqual(streams, ["intermediate:terrain-stream:full"])
        self.assertIn("artifact:small-caves:full-1m",
                      nodes["artifact:grids:full-1m"]["depends_on"])
        self.assertEqual(
            nodes["artifact:mesh:full-1m"]["depends_on"], streams
        )

    def test_registry_validation_rejects_broken_catalogues(self):
        def broken(mutate):
            data = copy.deepcopy(self.registry.data)
            mutate(data)
            with self.assertRaises(ValueError):
                Registry(data)

        broken(lambda d: d["sections"].append(dict(d["sections"][0])))
        broken(lambda d: d["sections"][1].update(
            files=[d["sections"][0]["files"][0]]))
        broken(lambda d: d["sections"][0].update(requires=["nope"]))
        broken(lambda d: d["sections"][0].update(script="nope"))
        broken(lambda d: d.update(format_version=1))

        def cycle(data):
            first, second = data["intermediates"][:2]
            first["inputs"] = [second["id"]]
            second["inputs"] = [first["id"]]

        broken(cycle)

    def test_estimate_is_critical_path_and_imported_sections_are_free(self):
        data = copy.deepcopy(self.registry.data)
        for row in data["sections"]:
            row["estimate"] = {"bytes": 100, "seconds": 10}
        for row in data["scripts"]:
            row["estimate"] = {"bytes": 0, "seconds": 0}
        registry = Registry(data)
        expanded = registry.expand_selection(
            {"sections": ["recipes", "blueprint-rules"]}, "subnautica"
        )
        estimate = registry.estimate(expanded)
        self.assertEqual(estimate["bytes"], 200)
        # Independent sections overlap; time is not their sum.
        self.assertEqual(estimate["seconds"], 10)
        self.assertFalse(estimate["unknown"])
        done = registry.estimate(expanded, imported={"recipes"})
        self.assertEqual(done["bytes"], 100)


def publish(root, registry, key, payloads=None, fingerprint="fp"):
    section = registry.sections[key]
    staging = Path(tempfile.mkdtemp(dir=root.parent))
    for name in section["files"]:
        target = staging / name
        if "." not in Path(name).name:
            target.mkdir(parents=True)
            (target / "data.bin").write_bytes(b"dir-" + name.encode())
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes((payloads or {}).get(name, name.encode()))
    return dataset.publish_section(
        root, section, staging, game_id="subnautica",
        source_fingerprint=fingerprint, script_id=section["script"],
        fingerprint="script-" + key,
    )


class DatasetTests(unittest.TestCase):
    def setUp(self):
        self.registry = Registry()
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "data"
        self.root.mkdir()

    def ready(self):
        dataset.ensure_root_manifest(self.root, "subnautica", "fp", "/game")

    def test_gate_states(self):
        self.assertEqual(dataset.gate(self.root, "subnautica"), "missing")
        (self.root / "recipes.json").write_text("[]")
        self.assertEqual(dataset.gate(self.root, "subnautica"), "legacy")
        (self.root / "manifest.json").write_text(
            json.dumps({"format_version": 1}))
        self.assertEqual(dataset.gate(self.root, "subnautica"), "legacy")
        (self.root / "manifest.json").write_text(
            json.dumps({"format_version": 3, "game_id": "subnautica"}))
        self.assertEqual(dataset.gate(self.root, "subnautica"), "future")
        (self.root / "manifest.json").write_text("{broken")
        self.assertEqual(dataset.gate(self.root, "subnautica"), "repair")
        self.ready()
        self.assertEqual(dataset.gate(self.root, "subnautica"), "ready")
        self.assertEqual(dataset.gate(self.root, "below-zero"), "repair")

    def test_publish_compose_and_status(self):
        self.ready()
        manifest = publish(self.root, self.registry, "recipes")
        self.assertEqual(manifest["section"], "recipes")
        self.assertEqual(
            (self.root / "sections/recipes/recipes.json").read_bytes(),
            b"recipes.json",
        )
        dataset.compose_view(self.root, self.registry)
        self.assertEqual((self.root / "recipes.json").read_bytes(),
                         b"recipes.json")
        status = dataset.section_status(
            self.root, self.registry.sections["recipes"],
            game_id="subnautica", source_fingerprint="fp",
        )
        self.assertEqual(status["status"], "imported")
        self.assertEqual(status["bytes"], manifest["bytes"])
        other = dataset.section_status(
            self.root, self.registry.sections["icons"],
            game_id="subnautica", source_fingerprint="fp",
        )
        self.assertEqual(other["status"], "not-imported")

    def test_publish_requires_exactly_the_owned_files(self):
        self.ready()
        publish(self.root, self.registry, "recipes",
                {"recipes.json": b"old"})
        section = self.registry.sections["recipes"]
        staging = Path(self.tmp.name) / "staging"
        staging.mkdir()
        (staging / "recipes.json").write_bytes(b"new")
        (staging / "planning.json").write_bytes(b"combined legacy file")
        with self.assertRaisesRegex(ValueError, "exactly"):
            dataset.publish_section(
                self.root, section, staging, game_id="subnautica",
                source_fingerprint="fp", script_id=section["script"],
                fingerprint="x",
            )
        self.assertEqual(
            (self.root / "sections/recipes/recipes.json").read_bytes(), b"old"
        )

    def test_status_partial_stale_and_failed(self):
        self.ready()
        publish(self.root, self.registry, "recipes")
        section = self.registry.sections["recipes"]

        def status(**kwargs):
            return dataset.section_status(
                self.root, section, game_id="subnautica",
                source_fingerprint=kwargs.pop("source", "fp"), **kwargs,
            )

        self.assertEqual(status(source="newer-game")["reason"], "game-updated")
        failed = {"recipes": {"failed_at_unix": 9999999999,
                              "message": "boom"}}
        self.assertEqual(status(failures=failed)["status"], "failed")
        target = self.root / "sections/recipes/recipes.json"
        target.write_bytes(b"tampered!")
        self.assertEqual(status()["status"], "stale")
        target.unlink()
        self.assertEqual(status()["status"], "partial")

    def test_legacy_dataset_reports_stale_never_imported(self):
        (self.root / "recipes.json").write_text("[]")
        (self.root / "manifest.json").write_text(
            json.dumps({"format_version": 1}))
        statuses = dataset.all_statuses(self.root, self.registry, "subnautica")
        self.assertEqual(statuses["recipes"]["status"], "stale")
        self.assertEqual(statuses["recipes"]["reason"], "legacy-format")
        self.assertEqual(statuses["icons"]["status"], "not-imported")

    def test_delete_sections_keeps_siblings_and_personal_files(self):
        self.ready()
        publish(self.root, self.registry, "recipes")
        publish(self.root, self.registry, "icons")
        dataset.compose_view(self.root, self.registry)
        (self.root / "pins.json").write_text("keep")
        dataset.delete_sections(self.root, ["icons"], self.registry)
        self.assertFalse((self.root / "sections/icons").exists())
        self.assertFalse((self.root / "crafting-icons").exists())
        self.assertFalse((self.root / "crafting-icons.json").exists())
        self.assertEqual((self.root / "recipes.json").read_bytes(),
                         b"recipes.json")
        self.assertEqual((self.root / "pins.json").read_text(), "keep")

    def test_compose_drops_sections_without_a_manifest(self):
        self.ready()
        publish(self.root, self.registry, "recipes")
        dataset.compose_view(self.root, self.registry)
        (self.root / "sections/recipes/section.json").unlink()
        dataset.compose_view(self.root, self.registry)
        self.assertFalse((self.root / "recipes.json").exists())
        status = dataset.section_status(
            self.root, self.registry.sections["recipes"],
            game_id="subnautica", source_fingerprint="fp",
        )
        self.assertEqual(status["status"], "partial")

    def test_all_statuses_exclude_subnautica_only_for_below_zero(self):
        statuses = dataset.all_statuses(self.root, self.registry, "below-zero")
        self.assertNotIn("lifepod", statuses)
        self.assertIn("fragment-models", statuses)


class OrchestratorTests(unittest.TestCase):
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

    def artifact(self, *parts):
        folder = self.root / "map-artifacts" / Path(*parts)
        folder.mkdir(parents=True)
        (folder / "artifact.json").write_text("{}")
        return folder

    def test_delete_mesh_cascades_to_mapping_and_depth_only(self):
        publish(self.root, self.registry, "recipes")
        dataset.compose_view(self.root, self.registry)
        mesh = self.artifact("meshes", "full-1m")
        mapping = self.artifact("mappings", "full-1m")
        depth = self.artifact("mesh-depth", "full-1m--full-1m")
        grid = self.artifact("grids", "full-1m")
        palette = self.artifact("palette")
        failures = Path(self.tmp.name) / "import-failures.json"
        failures.write_text(json.dumps(
            {"map-artifact:mesh:full-1m": {"message": "old"}}))
        with redirect_stdout(io.StringIO()):
            orchestrator.run_delete(
                self.plan(artifacts=[{"kind": "mesh", "id": "full-1m"}]),
                self.registry,
            )
        self.assertFalse(mesh.exists())
        self.assertFalse(mapping.exists())
        self.assertFalse(depth.exists())
        self.assertTrue(grid.exists())
        self.assertTrue(palette.exists())
        self.assertTrue((self.root / "recipes.json").exists())
        self.assertEqual(json.loads(failures.read_text()), {})

    def test_delete_icons_keeps_recipes(self):
        publish(self.root, self.registry, "recipes")
        publish(self.root, self.registry, "icons")
        dataset.compose_view(self.root, self.registry)
        with redirect_stdout(io.StringIO()):
            orchestrator.run_delete(
                self.plan(sections=["icons"]), self.registry
            )
        self.assertFalse((self.root / "sections/icons").exists())
        self.assertTrue((self.root / "sections/recipes").exists())
        self.assertTrue((self.root / "recipes.json").exists())

    def test_delete_palette_keeps_mapping(self):
        mapping = self.artifact("mappings", "full-1m")
        palette = self.artifact("palette")
        with redirect_stdout(io.StringIO()):
            orchestrator.run_delete(
                self.plan(checkboxes=["map-textures"]), self.registry
            )
        self.assertFalse(palette.exists())
        self.assertTrue(mapping.exists())

    def test_delete_tools_checkbox_removes_exactly_its_sections(self):
        for key in TOOLS + ["recipes"]:
            publish(self.root, self.registry, key)
        dataset.compose_view(self.root, self.registry)
        with redirect_stdout(io.StringIO()):
            orchestrator.run_delete(
                self.plan(checkboxes=["tools"]), self.registry
            )
        for key in TOOLS:
            self.assertFalse((self.root / "sections" / key).exists(), key)
        self.assertTrue((self.root / "sections/recipes").exists())
        self.assertTrue((self.root / "recipes.json").exists())
        self.assertFalse((self.root / "blueprint-rules.json").exists())

    def test_status_plan_reports_gate_and_sections(self):
        publish(self.root, self.registry, "recipes")
        out = io.StringIO()
        with redirect_stdout(out):
            code = orchestrator.main(
                ["--plan", json.dumps(self.plan(action="status"))]
            )
        self.assertEqual(code, 0)
        report = json.loads(out.getvalue())
        self.assertEqual(report["gate"], "ready")
        self.assertEqual(report["sections"]["recipes"]["status"], "imported")
        self.assertEqual(report["sections"]["icons"]["status"], "not-imported")

    def test_delete_plan_rejects_unknown_section(self):
        out = io.StringIO()
        with redirect_stdout(out):
            code = orchestrator.main(
                ["--plan", json.dumps(
                    self.plan(action="delete", sections=["terrain"]))]
            )
        self.assertEqual(code, 1)
        self.assertIn("Unknown import section", out.getvalue())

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
                return context.intermediate_dir(node["intermediate"])

            return SimpleNamespace(run=run)

        return module

    def run_import(self, plan, failing=()):
        with patch.object(orchestrator, "_script_module",
                          self.fake_scripts(failing)), \
                patch("lib.context.ImportContext.copy_to_build_data",
                      lambda self, staging, names: None), \
                redirect_stdout(io.StringIO()):
            return orchestrator.run_import(plan, self.registry)

    def test_import_publishes_independent_sections_despite_failure(self):
        result = self.run_import(
            self.plan(sections=["recipes", "blueprint-rules"]),
            failing={"section:recipes"},
        )
        self.assertEqual(result["failed_sections"], ["recipes"])
        self.assertTrue(
            (self.root / "sections/blueprint-rules/section.json").is_file()
        )
        self.assertTrue((self.root / "blueprint-rules.json").is_file())
        self.assertFalse((self.root / "sections/recipes").exists())
        failures = json.loads(
            (Path(self.tmp.name) / "import-failures.json").read_text()
        )
        self.assertIn("boom", failures["recipes"]["message"])

    def test_import_dependency_failure_skips_dependent(self):
        result = self.run_import(
            self.plan(sections=["icons"]), failing={"section:recipes"}
        )
        self.assertEqual(
            sorted(result["failed_sections"]), ["icons", "recipes"]
        )
        self.assertIn("Dependency failed", result["errors"]["section:icons"])
        self.assertFalse((self.root / "sections/icons").exists())

    def test_failed_import_leaves_legacy_dataset_untouched(self):
        legacy = Path(self.tmp.name) / "legacy"
        legacy.mkdir()
        (legacy / "recipes.json").write_text("old")
        (legacy / "manifest.json").write_text(
            json.dumps({"format_version": 1}))
        result = self.run_import(
            self.plan(output=str(legacy), sections=["recipes"]),
            failing={"section:recipes"},
        )
        self.assertEqual(result["failed_sections"], ["recipes"])
        self.assertEqual((legacy / "recipes.json").read_text(), "old")
        self.assertEqual(
            json.loads((legacy / "manifest.json").read_text()),
            {"format_version": 1},
        )
        self.assertEqual(
            [p.name for p in Path(self.tmp.name).glob("legacy.v2-*")], []
        )

    def test_successful_import_replaces_legacy_dataset(self):
        legacy = Path(self.tmp.name) / "legacy"
        legacy.mkdir()
        (legacy / "recipes.json").write_text("old")
        (legacy / "manifest.json").write_text(
            json.dumps({"format_version": 1}))
        result = self.run_import(
            self.plan(output=str(legacy), sections=["recipes"])
        )
        self.assertEqual(result["failed_sections"], [])
        self.assertEqual(dataset.gate(legacy, "subnautica"), "ready")
        self.assertEqual((legacy / "recipes.json").read_bytes(),
                         b"recipes.json")

    def test_standard_plan_has_no_dependency_cycle(self):
        expanded = self.registry.expand_selection(
            {
                "basic_preset": "standard",
                "basic_cards": {
                    "crafting": True,
                    "base-planning": True,
                    "tools": True,
                    "encyclopedia": True,
                    "events": True,
                },
            },
            "subnautica",
        )
        nodes = self.registry.script_plan(expanded)
        orchestrator._add_optional_context_dependencies(
            nodes, set(expanded["sections"])
        )
        by_id = {node["id"]: node for node in nodes}
        done = set()
        pending = set(by_id)
        while pending:
            ready = {
                node_id
                for node_id in pending
                if all(dep in done for dep in by_id[node_id]["depends_on"])
            }
            self.assertTrue(ready, f"dependency cycle among {sorted(pending)}")
            done.update(ready)
            pending.difference_update(ready)

    def test_progress_is_weighted_by_estimate(self):
        nodes = [
            {"id": "a", "label": "A", "estimate": {"seconds": 30}},
            {"id": "b", "label": "B", "estimate": {"seconds": 10}},
        ]
        events = []
        with patch.object(orchestrator, "emit",
                          lambda event, **values: events.append(values)):
            progress = orchestrator.Progress(nodes)
            progress.update("a", "running", reset=True)
            # No real count yet: indeterminate, no invented 5%.
            self.assertIsNone(events[-1]["steps"][0]["fraction"])
            self.assertAlmostEqual(events[-1]["script_progress"], 0.0)
            progress.report("a", 0.5, "1 / 2")
            progress.update("a", "done")
        self.assertAlmostEqual(events[-2]["script_progress"], 0.375)
        self.assertEqual(events[-2]["steps"][0]["detail"], "1 / 2")
        self.assertAlmostEqual(events[-1]["script_progress"], 0.75)
        steps = {step["id"]: step for step in events[-1]["steps"]}
        self.assertEqual(steps["a"]["state"], "done")
        self.assertEqual(steps["b"]["state"], "pending")
        self.assertIsNone(steps["b"]["fraction"])


class PlacementIdTests(unittest.TestCase):
    def placement_ids(self, root, objects, slots=()):
        from lib import stages

        data = root / "build/data"
        data.mkdir(parents=True, exist_ok=True)
        (data / "metadata.json").write_text(json.dumps({
            "types": [{"prefab": "Quartz"}, {"prefab": "Titanium"}],
            "sources": ["batch-a", "batch-b"],
        }))
        (data / "objects.bin").write_bytes(b"".join(
            struct.pack("<fffII", *record) for record in objects
        ))
        (data / "slots.bin").write_bytes(b"".join(
            struct.pack("<fffIIfI", *record) for record in slots
        ))
        context = SimpleNamespace(
            seed_build_data=lambda: None,
            importer=SimpleNamespace(build=root / "build"),
        )
        stages._placement_ids(context)
        return json.loads((data / "placement-ids.json").read_text())

    def test_ids_are_stable_under_reordering_and_removal(self):
        quartz = (1.0, 2.0, 3.0, 0, 0)
        titanium = (4.0, 5.0, 6.0, 1, 1)
        other = (7.0, 8.0, 9.0, 0, 1)
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            first = self.placement_ids(root, [quartz, titanium, other])
            reordered = self.placement_ids(root, [other, quartz, titanium])
            self.assertEqual(first["objects"][0], reordered["objects"][1])
            self.assertEqual(first["objects"][1], reordered["objects"][2])
            trimmed = self.placement_ids(root, [quartz, titanium])
            self.assertEqual(trimmed["objects"], first["objects"][:2])
            self.assertTrue(
                all(value.startswith("obj:") for value in first["objects"])
            )

    def test_identical_placements_get_distinct_ids(self):
        record = (1.0, 2.0, 3.0, 0, 0)
        slot = (1.0, 2.0, 3.0, 4, 5, 0.5, 0)
        with tempfile.TemporaryDirectory() as temp:
            document = self.placement_ids(
                Path(temp), [record, record], [slot, slot]
            )
        self.assertEqual(len(set(document["objects"])), 2)
        self.assertEqual(len(set(document["slots"])), 2)
        self.assertTrue(
            all(value.startswith("slot:") for value in document["slots"])
        )


if __name__ == "__main__":
    unittest.main()
