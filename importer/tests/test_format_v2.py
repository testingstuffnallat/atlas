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
from lib import dataset, stages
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
    "save-floorplans",
    "pda-signal-icons",
    "builder-catalogue",
]


class RegistryExpansionTests(unittest.TestCase):
    def setUp(self):
        self.registry = Registry()

    def test_registry_shape_has_no_legacy_sections(self):
        keys = [row["key"] for row in self.registry.data["sections"]]
        self.assertEqual(len(keys), 36)
        for legacy in ("terrain", "mesh3d", "terrain-colours", "planning",
                       "field-guide", "base-planner", "map", "crafting"):
            self.assertNotIn(legacy, keys)
        for split in ("aurora-shape", "aurora-hazards", "builder-catalogue",
                      "placement-rules", "builder-models",
                      "save-floorplans", "pda-signal-icons"):
            self.assertIn(split, keys)

    def test_gitignore_covers_every_registry_generated_name(self):
        # .gitignore is hand-maintained; derive the expected names
        # from the registry so a new section's files cannot become
        # committable by accident. Format-v2 structure names too.
        gitignore = (BASE.parent / ".gitignore").read_text(encoding="utf-8")
        patterns = {
            line.strip()
            for line in gitignore.splitlines()
            if line.strip() and not line.startswith("#")
        }
        generated = {
            name
            for section in self.registry.data["sections"]
            for name in section["files"]
        } | {"sections", "section.json", "map-artifacts", "artifact.json"}
        missing = sorted(
            name
            for name in generated
            if f"**/{name}" not in patterns and f"**/{name}/" not in patterns
        )
        self.assertEqual(missing, [])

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

    def test_save_map_sections_are_default_subnautica_map_objects(self):
        for key, label, files in (
            ("save-floorplans", "Vehicle and Lifepod Floor Plans",
             ["save-floorplans.json"]),
            ("pda-signal-icons", "PDA Signal Icons",
             ["ping-icons", "ping-icons.json"]),
        ):
            section = self.registry.sections[key]
            self.assertEqual(section["group"], "Map")
            self.assertEqual(section["label"], label)
            self.assertEqual(section["files"], files)
            self.assertEqual(section["games"], ["subnautica"])
            self.assertTrue(section["default"])
            self.assertFalse(section["unfinished"])
            script = self.registry.scripts[section["script"]]
            self.assertTrue(script["fingerprint_files"])
            for name in script["fingerprint_files"]:
                self.assertTrue((BASE.parent / name).is_file(), name)
        expanded = self.registry.expand_selection(
            {"checkboxes": ["map-objects"]}, "subnautica"
        )
        self.assertEqual(
            expanded["sections"],
            ["world", "item-data", "sites",
             "save-floorplans", "pda-signal-icons"],
        )
        nodes = self.registry.script_plan(expanded)
        planned = {n["section"] for n in nodes if n["kind"] == "section"}
        self.assertTrue({"save-floorplans", "pda-signal-icons"} <= planned)
        for node in nodes:
            if node.get("section") in ("save-floorplans", "pda-signal-icons"):
                self.assertTrue(node["fingerprint_files"])

    def test_below_zero_has_no_mini2_or_subnautica_only_sections(self):
        for preset in ("low", "standard", "ultra"):
            expanded = self.registry.expand_selection(
                {"basic_preset": preset}, "below-zero"
            )
            self.assertEqual(
                expanded["sections"],
                ["world", "item-data", "sites", "builder-catalogue"],
                preset,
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
        with self.assertRaisesRegex(ValueError, "not available for Below Zero"):
            self.registry.expand_selection({"sections": ["lifepod"]}, "below-zero")
        with self.assertRaisesRegex(ValueError, "Scanner Terrain"):
            self.registry.expand_selection(
                {"artifacts": [{"kind": "mesh", "id": "mini2-1m"}]},
                "below-zero",
            )

    def test_mini2_mapping_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "Scanner Terrain Texture Mapping"):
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
        depth = nodes["artifact:mesh-depth:full-quarter:full-1m"]
        self.assertIn("artifact:mesh:full-quarter", depth["depends_on"])
        self.assertIn("artifact:grids:full-1m", depth["depends_on"])

        # The same mesh paired with two grids is two nodes, not
        # one silently replacing the other.
        expanded = self.registry.expand_selection(
            {"artifacts": [
                {"kind": "mesh-depth", "id": "full-quarter",
                 "grid_id": "full-1m"},
                {"kind": "mesh-depth", "id": "full-quarter",
                 "grid_id": "mini2-1m"},
            ]},
            "subnautica",
        )
        nodes = {n["id"]: n for n in self.registry.script_plan(expanded)}
        self.assertIn("artifact:mesh-depth:full-quarter:full-1m", nodes)
        self.assertIn("artifact:mesh-depth:full-quarter:mini2-1m", nodes)

    def test_exact_artifacts_do_not_reimport_ready_prerequisites(self):
        for artifacts in (
            [{"kind": "mapping", "id": "full-1m"}],
            [{"kind": "mesh-depth", "id": "full-1m", "grid_id": "full-1m"}],
        ):
            expanded = self.registry.expand_selection(
                {"artifacts": artifacts}, "subnautica", exact_artifacts=True
            )
            self.assertEqual(expanded["artifacts"], artifacts)
            nodes = {n["id"]: n for n in self.registry.script_plan(expanded)}
            for node in nodes.values():
                self.assertTrue(
                    all(dep in nodes for dep in node["depends_on"]), node
                )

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
            row["estimate"] = {"bytes": 100, "seconds": 10, "basis": "cold-estimated"}
        for row in data["scripts"]:
            row["estimate"] = {"bytes": 0, "seconds": 0, "basis": "cold-estimated"}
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
        code_fingerprint=registry.code_fingerprint(section["script"]),
    )


class EstimateTests(unittest.TestCase):
    def setUp(self):
        self.registry = Registry()

    def test_terrain_stream_and_small_caves_estimates_included(self):
        expanded = self.registry.expand_selection(
            {"artifacts": [{"kind": "grids", "id": "full-1m"}]},
            "subnautica",
        )
        nodes = {node["id"]: node for node in self.registry.script_plan(expanded)}
        stream = nodes["intermediate:terrain-stream:full"]["estimate"]
        self.assertGreater(stream["seconds"], 0)
        caves = nodes["artifact:small-caves:full-1m"]["estimate"]
        self.assertGreater(caves["bytes"], 0)
        self.assertGreater(caves["seconds"], 0)
        estimate = self.registry.estimate(expanded)
        self.assertFalse(estimate["unknown"])
        # Critical path runs through terrain stream then caves/grid.
        self.assertGreaterEqual(
            estimate["seconds"], stream["seconds"] + caves["seconds"]
        )
        self.assertGreaterEqual(estimate["bytes"], caves["bytes"])

    def test_mesh_depth_estimate_scales_by_resolution(self):
        expanded = self.registry.expand_selection(
            {"artifacts": [
                {"kind": "mesh-depth", "id": "full-1m", "grid_id": "full-1m"}
            ]},
            "subnautica",
        )
        low = self.registry.estimate(expanded, mesh_depth_resolution=4096)
        base = self.registry.estimate(expanded, mesh_depth_resolution=8192)
        high = self.registry.estimate(expanded, mesh_depth_resolution=12288)
        self.assertLess(low["bytes"], base["bytes"])
        self.assertLess(base["bytes"], high["bytes"])
        self.assertLess(low["seconds"], base["seconds"])
        self.assertLess(base["seconds"], high["seconds"])


class DatasetTests(unittest.TestCase):
    def setUp(self):
        self.registry = Registry()
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "data"
        self.root.mkdir()

    def ready(self):
        dataset.ensure_root_manifest(self.root, "subnautica", "fp", "/game")

    def section(self, key):
        section = self.registry.sections[key]
        return {
            **section,
            "code_fingerprint": self.registry.code_fingerprint(
                section["script"]
            ),
        }

    def test_manifest_fsync_uses_writable_handle(self):
        # Windows FlushFileBuffers rejects read-only handles.
        real_fsync = dataset.os.fsync
        def checked_fsync(fd):
            self.assertEqual(dataset.os.write(fd, b""), 0)
            return real_fsync(fd)
        with patch.object(dataset.os, "fsync", checked_fsync):
            self.ready()
            publish(self.root, self.registry, "recipes")

    def test_gate_states(self):
        self.assertEqual(dataset.gate(self.root, "subnautica"), "missing")
        # Fresh-install state/cache files and v2 folders are not
        # legacy flat data.
        for name in ("game-icon.png", "import-failures.json",
                     "setup-selection.json", "appearance.json"):
            (self.root / name).write_text("{}")
        (self.root / "sections/recipes").mkdir(parents=True)
        (self.root / "sections/recipes/section.json").write_text("{}")
        (self.root / "map-artifacts").mkdir()
        (self.root / "map-artifacts/x.bin").write_bytes(b"x")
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
            self.root, self.section("recipes"),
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

    def test_publish_ignores_os_metadata_in_staging(self):
        # Finder drops .DS_Store into staging folders; it must not
        # fail the exact-contents validation or be published.
        self.ready()
        section = self.registry.sections["recipes"]
        staging = Path(self.tmp.name) / "staging"
        staging.mkdir()
        (staging / "recipes.json").write_bytes(b"new")
        (staging / ".DS_Store").write_bytes(b"metadata")
        (staging / "Thumbs.db").write_bytes(b"metadata")
        (staging / "desktop.ini").write_bytes(b"metadata")
        manifest = dataset.publish_section(
            self.root, section, staging, game_id="subnautica",
            source_fingerprint="fp", script_id=section["script"],
            fingerprint="x",
        )
        published = self.root / "sections/recipes"
        self.assertEqual(
            sorted(path.name for path in published.iterdir()),
            ["recipes.json", "section.json"],
        )
        self.assertEqual(manifest["bytes"], 3)

    def test_status_partial_stale_and_failed(self):
        self.ready()
        publish(self.root, self.registry, "recipes")
        section = self.section("recipes")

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

    def test_status_fails_closed_on_unverifiable_manifest(self):
        self.ready()
        publish(self.root, self.registry, "recipes")
        # No expected code fingerprint: unverifiable, never Imported.
        status = dataset.section_status(
            self.root, self.registry.sections["recipes"],
            game_id="subnautica", source_fingerprint="fp",
        )
        self.assertEqual(status["status"], "stale")
        self.assertEqual(status["reason"], "script-updated")
        # No root source fingerprint: same.
        status = dataset.section_status(
            self.root, self.section("recipes"),
            game_id="subnautica", source_fingerprint=None,
        )
        self.assertEqual(status["status"], "stale")
        self.assertEqual(status["reason"], "game-updated")
        # Recorded facts must name exactly the section's files.
        manifest_path = self.root / "sections/recipes/section.json"
        manifest = json.loads(manifest_path.read_text())
        for facts in (
            [],
            manifest["files"] + manifest["files"],
            manifest["files"] + [{"path": "extra.json"}],
            [{"path": "other.json"}],
            ["recipes.json"],
        ):
            broken = {**manifest, "files": facts}
            manifest_path.write_text(json.dumps(broken))
            status = dataset.section_status(
                self.root, self.section("recipes"),
                game_id="subnautica", source_fingerprint="fp",
            )
            self.assertEqual(status["status"], "stale", facts)
            self.assertEqual(status["reason"], "manifest-mismatch", facts)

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
            self.root, self.section("recipes"),
            game_id="subnautica", source_fingerprint="fp",
        )
        self.assertEqual(status["status"], "partial")

    def test_compose_rejects_mismatched_manifest(self):
        self.ready()
        publish(self.root, self.registry, "recipes")
        manifest_path = self.root / "sections/recipes/section.json"
        manifest = json.loads(manifest_path.read_text())
        manifest["game_id"] = "below-zero"
        manifest_path.write_text(json.dumps(manifest))
        dataset.compose_view(self.root, self.registry)
        self.assertFalse((self.root / "recipes.json").exists())

    def test_compose_failure_restores_previous_flat_view(self):
        self.ready()
        publish(self.root, self.registry, "recipes", {"recipes.json": b"old"})
        dataset.compose_view(self.root, self.registry)
        publish(self.root, self.registry, "recipes", {"recipes.json": b"new!"})
        real_link = dataset._link_or_copy

        def fail_link(source, destination):
            if destination.name == "recipes.json":
                raise OSError("compose boom")
            return real_link(source, destination)

        with patch.object(dataset, "_link_or_copy", fail_link):
            with self.assertRaisesRegex(OSError, "compose boom"):
                dataset.compose_view(self.root, self.registry)
        self.assertEqual((self.root / "recipes.json").read_bytes(), b"old")
        self.assertFalse(any(self.root.glob(".compose-backup-*")))

    def test_root_source_preserved_until_publish_succeeds(self):
        self.ready()
        dataset.ensure_root_manifest(
            self.root, "subnautica", "other-install", "/elsewhere",
            update_source=False,
        )
        self.assertEqual(dataset.root_manifest(self.root)["source_fingerprint"], "fp")
        dataset.ensure_root_manifest(
            self.root, "subnautica", "other-install", "/elsewhere"
        )
        self.assertEqual(
            dataset.root_manifest(self.root)["source_fingerprint"],
            "other-install",
        )

    def test_prune_unreferenced_icon_and_audio_files(self):
        data = Path(self.tmp.name) / "build-data"
        for folder, index_name, index in (
            (
                "crafting-icons",
                "crafting-icons.json",
                {"kept": "crafting-icons/kept.png"},
            ),
            (
                "event-audio",
                "event-audio.json",
                {"tracks": {"x": {"audio": [{"path": "event-audio/kept.wav"}]}}},
            ),
        ):
            (data / folder).mkdir(parents=True)
            kept = "kept.png" if folder == "crafting-icons" else "kept.wav"
            orphan = "orphan.png" if folder == "crafting-icons" else "orphan.wav"
            (data / folder / kept).write_bytes(b"kept")
            (data / folder / orphan).write_bytes(b"orphan")
            (data / index_name).write_text(json.dumps(index))
        import threading

        context = SimpleNamespace(
            importer=SimpleNamespace(build=Path(self.tmp.name) / "build"),
            locks={"build-data": threading.RLock()},
        )
        # _data() is build/data; point the fixture there.
        (Path(self.tmp.name) / "build").mkdir(exist_ok=True)
        if data.exists():
            import shutil

            shutil.move(str(data), str(Path(self.tmp.name) / "build/data"))
        with patch.object(stages, "_imp", return_value=context.importer):
            stages._prune_unreferenced(
                context, "crafting-icons", "crafting-icons.json"
            )
            stages._prune_unreferenced(context, "event-audio", "event-audio.json")
        build_data = Path(self.tmp.name) / "build/data"
        self.assertTrue((build_data / "crafting-icons/kept.png").exists())
        self.assertFalse((build_data / "crafting-icons/orphan.png").exists())
        self.assertTrue((build_data / "event-audio/kept.wav").exists())
        self.assertFalse((build_data / "event-audio/orphan.wav").exists())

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

    def test_delete_mesh_deletes_exactly_the_confirmed_set(self):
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
        # Dependents are kept unless named in the plan.
        self.assertTrue(mapping.exists())
        self.assertTrue(depth.exists())
        self.assertTrue(grid.exists())
        self.assertTrue(palette.exists())
        self.assertTrue((self.root / "recipes.json").exists())
        self.assertEqual(json.loads(failures.read_text()), {})

    def test_delete_grid_keeps_mesh_depth(self):
        grid = self.artifact("grids", "full-1m")
        depth = self.artifact("mesh-depth", "full-1m--full-1m")
        with redirect_stdout(io.StringIO()):
            orchestrator.run_delete(
                self.plan(artifacts=[{"kind": "grids", "id": "full-1m"}]),
                self.registry,
            )
        self.assertFalse(grid.exists())
        self.assertTrue(depth.exists())

    def test_delete_composed_views_only_when_named(self):
        views = self.artifact("views", "full-1m")
        mesh = self.artifact("meshes", "full-1m")
        with redirect_stdout(io.StringIO()):
            orchestrator.run_delete(
                self.plan(artifacts=[{"kind": "mesh", "id": "full-1m"}]),
                self.registry,
            )
        self.assertFalse(mesh.exists())
        self.assertTrue(views.exists())
        with redirect_stdout(io.StringIO()):
            orchestrator.run_delete(
                self.plan(delete_composed_views=True), self.registry
            )
        self.assertFalse((self.root / "map-artifacts/views").exists())

    def test_delete_empty_selection_is_rejected(self):
        with redirect_stdout(io.StringIO()):
            with self.assertRaisesRegex(ValueError, "at least one"):
                orchestrator.run_delete(self.plan(), self.registry)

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
                redirect_stdout(io.StringIO()):
            return orchestrator.run_import(plan, self.registry)

    def run_import_events(self, plan, failing=()):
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
        return result, events

    def test_dependency_failed_records_failure_and_structured_result(self):
        result, events = self.run_import_events(
            self.plan(sections=["icons"]), failing={"section:recipes"}
        )
        failures = json.loads(
            (Path(self.tmp.name) / "import-failures.json").read_text()
        )
        self.assertIn("Required data failed: Recipes", failures["icons"]["message"])
        self.assertIn("boom", failures["recipes"]["message"])
        by_key = {
            event["key"]: event["status"]
            for event in events
            if event.get("event") == "section-result" and event.get("key")
        }
        self.assertEqual(by_key["icons"], "dependency-failed")
        self.assertEqual(by_key["recipes"], "failed")
        self.assertTrue(any(
            event.get("event") == "job-result" for event in events
        ))

    def test_unschedulable_records_failure_and_structured_result(self):
        cyclic = [{
            "id": "section:recipes",
            "kind": "section",
            "section": "recipes",
            "script": "recipes",
            "label": "Recipes",
            "resource": "cpu",
            "depends_on": ["section:recipes"],
            "estimate": None,
        }]
        out = io.StringIO()
        with patch.object(self.registry, "script_plan",
                          lambda expanded, resolution=None: cyclic), \
                patch.object(self.registry, "estimate",
                             lambda expanded, **kwargs: {"bytes": 0, "seconds": 0}), \
                redirect_stdout(out):
            result = orchestrator.run_import(
                self.plan(sections=["recipes"]), self.registry
            )
        self.assertEqual(result["failed_sections"], ["recipes"])
        failures = json.loads(
            (Path(self.tmp.name) / "import-failures.json").read_text()
        )
        self.assertIn("Unschedulable", failures["recipes"]["message"])
        statuses = [
            json.loads(line)["status"]
            for line in out.getvalue().splitlines()
            if line.startswith("{")
            and json.loads(line).get("event") == "section-result"
        ]
        self.assertEqual(statuses, ["unschedulable"])

    def test_empty_selection_is_rejected(self):
        with redirect_stdout(io.StringIO()):
            with self.assertRaisesRegex(ValueError, "at least one"):
                orchestrator.run_import(self.plan(), self.registry)

    def test_cancelled_is_not_failed_and_records_no_failure(self):
        cancel = Path(self.tmp.name) / "cancel"
        cancel.write_text("cancel")
        result, events = self.run_import_events(
            self.plan(sections=["recipes"], cancel_file=str(cancel))
        )
        self.assertTrue(result["cancelled"])
        self.assertEqual(result["failed_sections"], [])
        self.assertFalse((Path(self.tmp.name) / "import-failures.json").exists())
        statuses = [
            event["status"]
            for event in events
            if event.get("event") == "section-result"
        ]
        self.assertIn("cancelled", statuses)
        self.assertNotIn("failed", statuses)
        self.assertFalse(any(
            event.get("event") == "section-failed" for event in events
        ))

    def test_fresh_dataset_publishes_success_despite_sibling_failure(self):
        fresh = Path(self.tmp.name) / "fresh"
        (fresh / "map-artifacts").mkdir(parents=True)
        result, events = self.run_import_events(
            self.plan(
                output=str(fresh),
                sections=["recipes", "blueprint-rules"],
            ),
            failing={"section:blueprint-rules"},
        )
        self.assertEqual(result["failed_sections"], ["blueprint-rules"])
        self.assertEqual(dataset.gate(fresh, "subnautica"), "ready")
        self.assertTrue((fresh / "sections/recipes/section.json").is_file())
        self.assertTrue((fresh / "recipes.json").is_file())
        self.assertFalse((fresh / "sections/blueprint-rules").exists())
        self.assertEqual(
            [p.name for p in Path(self.tmp.name).glob("fresh.v2-*")], []
        )
        recipe_statuses = [
            event["status"]
            for event in events
            if event.get("event") == "section-result"
            and event.get("key") == "recipes"
        ]
        self.assertEqual(recipe_statuses, ["published"])
        failures = json.loads(
            (Path(self.tmp.name) / "import-failures.json").read_text()
        )
        self.assertIn("boom", failures["blueprint-rules"]["message"])
        self.assertNotIn("recipes", failures)

    def test_staged_success_discarded_after_sibling_failure_keeps_failure(self):
        legacy = Path(self.tmp.name) / "legacy"
        legacy.mkdir()
        (legacy / "manifest.json").write_text(
            json.dumps({"format_version": 1}))
        failures_path = Path(self.tmp.name) / "import-failures.json"
        failures_path.write_text(json.dumps(
            {"recipes": {"message": "previous failure", "failed_at_unix": 1}}))
        result, events = self.run_import_events(
            self.plan(
                output=str(legacy),
                sections=["recipes", "blueprint-rules"],
            ),
            failing={"section:blueprint-rules"},
        )
        self.assertEqual(result["failed_sections"], ["blueprint-rules"])
        failures = json.loads(failures_path.read_text())
        # Staged-then-discarded recipes neither clears its previous
        # failure nor is newly marked; the genuine failure is.
        self.assertEqual(failures["recipes"]["message"], "previous failure")
        self.assertIn("boom", failures["blueprint-rules"]["message"])
        recipe_statuses = [
            event["status"]
            for event in events
            if event.get("event") == "section-result"
            and event.get("key") == "recipes"
        ]
        self.assertEqual(recipe_statuses, ["staged", "discarded"])
        self.assertFalse(any(
            event.get("event") == "section-complete"
            and event.get("key") == "recipes"
            for event in events
        ))

    def test_staged_success_clears_failure_only_after_swap(self):
        legacy = Path(self.tmp.name) / "legacy"
        legacy.mkdir()
        (legacy / "manifest.json").write_text(
            json.dumps({"format_version": 1}))
        failures_path = Path(self.tmp.name) / "import-failures.json"
        failures_path.write_text(json.dumps(
            {"recipes": {"message": "previous failure", "failed_at_unix": 1}}))
        result, events = self.run_import_events(
            self.plan(output=str(legacy), sections=["recipes"])
        )
        self.assertEqual(result["failed_sections"], [])
        self.assertEqual(json.loads(failures_path.read_text()), {})
        recipe_statuses = [
            event["status"]
            for event in events
            if event.get("event") == "section-result"
            and event.get("key") == "recipes"
        ]
        self.assertEqual(recipe_statuses, ["staged", "published"])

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
        self.assertIn("Required data failed: Recipes", result["errors"]["section:icons"])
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

    def test_progress_forecast_uses_remaining_dag_not_parallel_work(self):
        clock = [100.0]
        nodes = [
            {"id": f"short-{index}", "label": f"Short {index}",
             "depends_on": [], "resource": "cpu",
             "estimate": {"seconds": 10}}
            for index in range(20)
        ] + [
            {"id": "terrain", "label": "Terrain Data", "depends_on": [],
             "resource": "terrain", "estimate": {"seconds": 319},
             "progress_phases": {"full-terrain": 0.95}},
            {"id": "mesh", "label": "Mesh", "depends_on": ["terrain"],
             "resource": "terrain", "estimate": {"seconds": 22}},
            {"id": "mapping", "label": "Mapping", "depends_on": ["mesh"],
             "resource": "cpu", "estimate": {"seconds": 34}},
        ]
        events = []
        with patch.object(orchestrator, "emit",
                          lambda event, **values: events.append(values)):
            progress = orchestrator.Progress(
                nodes, elapsed_offset=43, now=lambda: clock[0]
            )
            for node in nodes[:20]:
                progress.update(node["id"], "done")
            progress.update("terrain", "running", reset=True)
            progress.report("terrain", 293 / 5416, "293 / 5,416", "full-terrain")
        self.assertLessEqual(events[-1]["script_progress"], 0.2)
        self.assertGreaterEqual(events[-1]["remaining_seconds"], 300)
        self.assertEqual(events[-1]["current_step"], "Terrain Data")
        self.assertAlmostEqual(events[-1]["elapsed_seconds"], 43)

    def test_progress_simulation_respects_dependencies_and_resource_caps(self):
        nodes = [
            {"id": f"cpu-{index}", "label": f"CPU {index}",
             "depends_on": [], "resource": "cpu",
             "estimate": {"seconds": 10}}
            for index in range(5)
        ] + [
            {"id": "tail", "label": "Tail", "depends_on": ["cpu-0"],
             "resource": "io", "estimate": {"seconds": 7}},
        ]
        events = []
        with patch.object(orchestrator, "emit",
                          lambda event, **values: events.append(values)):
            progress = orchestrator.Progress(nodes, now=lambda: 0.0)
            progress.emit_progress()
        # Four CPU nodes run at once; the fifth waits. Tail can run
        # beside that fifth node, so makespan is 20s, not 57s summed.
        self.assertAlmostEqual(events[-1]["remaining_seconds"], 20)

    def test_queued_node_is_not_current_and_latest_finish_wins(self):
        nodes = [
            {"id": "prefab", "label": "Placed Objects", "depends_on": [],
             "resource": "assetstudio", "estimate": {"seconds": 15}},
            {"id": "terrain", "label": "Terrain Data", "depends_on": [],
             "resource": "terrain", "estimate": {"seconds": 319}},
            {"id": "waiting", "label": "Waiting", "depends_on": [],
             "resource": "terrain", "estimate": {"seconds": 500}},
        ]
        events = []
        with patch.object(orchestrator, "emit",
                          lambda event, **values: events.append(values)):
            progress = orchestrator.Progress(nodes, now=lambda: 0.0)
            progress.update("waiting", "queued")
            progress.update("prefab", "running", reset=True)
            progress.update("terrain", "running", reset=True)
        self.assertEqual(events[-1]["current_step"], "Terrain Data + 1 more")
        steps = {step["id"]: step for step in events[-1]["steps"]}
        self.assertEqual(steps["waiting"]["state"], "queued")
        self.assertEqual(steps["terrain"]["state"], "active")

    def test_forecast_overall_is_monotonic_when_node_overruns(self):
        clock = [0.0]
        nodes = [
            {"id": "a", "label": "A", "depends_on": [], "resource": "cpu",
             "estimate": {"seconds": 10}},
        ]
        events = []
        with patch.object(orchestrator, "emit",
                          lambda event, **values: events.append(values)):
            progress = orchestrator.Progress(nodes, now=lambda: clock[0])
            progress.update("a", "running", reset=True)
            clock[0] = 9.0
            progress.emit_progress()
            first = events[-1]["script_progress"]
            clock[0] = 100.0
            progress.emit_progress()
        self.assertGreaterEqual(events[-1]["script_progress"], first)
        self.assertGreater(events[-1]["remaining_seconds"], 0)

    def test_generic_count_is_detail_only_and_phase_is_scoped(self):
        nodes = [
            {
                "id": "a",
                "label": "A",
                "depends_on": [],
                "resource": "cpu",
                "estimate": {"seconds": 100},
                "progress_phases": {"small": 0.05, "large": 0.9},
            }
        ]
        events = []
        with patch.object(orchestrator, "emit",
                          lambda event, **values: events.append(values)):
            progress = orchestrator.Progress(nodes)
            progress.update("a", "running", reset=True)
            progress.report("a", 1.0, "1 / 1")
            self.assertIsNone(events[-1]["steps"][0]["fraction"])
            self.assertEqual(events[-1]["steps"][0]["detail"], "1 / 1")
            progress.report("a", 1.0, "1 / 1", "small")
            self.assertAlmostEqual(events[-1]["steps"][0]["fraction"], 0.05)
            progress.report("a", 0.5, "5 / 10", "large")
            self.assertAlmostEqual(events[-1]["steps"][0]["fraction"], 0.5)
            # A later lower count in the same phase cannot rewind it.
            progress.report("a", 0.25, "later", "large")
            self.assertAlmostEqual(events[-1]["steps"][0]["fraction"], 0.5)

    def test_cold_standard_replay_at_terrain_293_of_5416(self):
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
        clock = [61.0]
        events = []
        with patch.object(orchestrator, "emit",
                          lambda event, **values: events.append(values)):
            progress = orchestrator.Progress(
                nodes, elapsed_offset=61, now=lambda: clock[0]
            )
            # Cold-log milestones by 1:01, including 13s bootstrap.
            done = {
                "intermediate:schema-evidence",
                "intermediate:asset-exports",
                "intermediate:main-scene-dump",
                "intermediate:techdata",
                "intermediate:world-decode",
                "intermediate:pda-entries",
                "section:encyclopedia-entries",
                "section:lifepod",
                "section:recipes",
                "section:sea-treader",
                "section:vehicle-bay",
                "section:icons",
                "section:encyclopedia-images",
                "artifact:palette:palette",
            }
            for node_id in done:
                if node_id in progress.by_id:
                    progress.update(node_id, "done")
            for node_id in (
                "intermediate:prefab-dumps",
                "intermediate:prefab-data",
                "section:event-entries",
                "section:audio",
            ):
                if node_id in progress.by_id:
                    progress.update(node_id, "running", reset=True)
            terrain = "intermediate:terrain-stream:full"
            progress.update(terrain, "running", reset=True)
            progress.node_started[terrain] = 34.0
            progress.report(
                terrain, 293 / 5416, "293 / 5,416", "full-terrain"
            )
        self.assertLessEqual(events[-1]["script_progress"], 0.2)
        self.assertGreaterEqual(events[-1]["remaining_seconds"], 300)
        self.assertTrue(events[-1]["current_step"].startswith("Full Terrain Data"))


class FailureFileContractTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "data"
        self.root.mkdir()
        self.failures = Path(self.tmp.name) / "import-failures.json"
        self.plan = {"failure_file": str(self.failures)}

    def record(self, key, message):
        with redirect_stdout(io.StringIO()):
            orchestrator._record_failure(self.plan, self.root, key, message)

    def test_failure_record_fsync_uses_writable_handle(self):
        real_fsync = orchestrator.os.fsync
        def checked_fsync(fd):
            self.assertEqual(orchestrator.os.write(fd, b""), 0)
            return real_fsync(fd)
        with patch.object(orchestrator.os, "fsync", checked_fsync):
            self.record("section:recipes", "failed")

    def test_canonical_keys_and_bounded_message(self):
        self.record("map-artifact:grids:full-1m", "x" * 5000)
        self.record("map-artifact:palette:palette", "é" * 3000)
        self.record(
            orchestrator.artifact_failure_key(
                {"kind": "mesh-depth", "id": "full-1m", "grid_id": "full-1m"}
            ),
            "depth",
        )
        doc = json.loads(self.failures.read_text())
        self.assertEqual(
            set(doc),
            {
                "map-artifact:grid:full-1m",
                "map-artifact:palette",
                "map-artifact:mesh-depth:full-1m:full-1m",
            },
        )
        for failure in doc.values():
            self.assertLessEqual(len(failure["message"].encode()), 4096)
        self.assertFalse((Path(self.tmp.name) / ".import-failures.lock").exists())
        # Clearing by a legacy spelling removes the canonical key.
        self.record("map-artifact:grids:full-1m", None)
        self.assertNotIn(
            "map-artifact:grid:full-1m", json.loads(self.failures.read_text())
        )

    def test_corrupt_file_is_preserved_not_overwritten(self):
        self.failures.write_bytes(b"{not json")
        self.record("recipes", "boom")
        backups = list(Path(self.tmp.name).glob("import-failures.json.corrupt-*"))
        self.assertEqual(len(backups), 1)
        self.assertEqual(backups[0].read_bytes(), b"{not json")
        self.assertIn("recipes", json.loads(self.failures.read_text()))

    def test_oversized_existing_message_is_corrupt_and_preserved(self):
        self.failures.write_text(json.dumps(
            {"recipes": {"message": "x" * 4097, "failed_at_unix": 1}}
        ))
        self.assertIn(
            "corrupt-import-failures", orchestrator._read_failures(self.failures)
        )
        self.record("audio", "boom")
        self.assertEqual(
            len(list(Path(self.tmp.name).glob("import-failures.json.corrupt-*"))), 1
        )

    def test_live_lock_is_respected(self):
        lock = Path(self.tmp.name) / ".import-failures.lock"
        lock.write_text("other-holder\n")
        with patch.object(orchestrator.time, "sleep", side_effect=RuntimeError("waited")):
            with self.assertRaisesRegex(RuntimeError, "waited"):
                self.record("recipes", "boom")
        self.assertEqual(lock.read_text(), "other-holder\n")
        self.assertFalse(self.failures.exists())

    def test_missing_mesh_depth_grid_is_a_clear_error(self):
        with self.assertRaisesRegex(ValueError, "requires a Terrain Grid"):
            orchestrator.artifact_failure_key(
                {"kind": "mesh-depth", "id": "full-1m"}
            )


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
