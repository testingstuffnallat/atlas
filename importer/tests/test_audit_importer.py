"""Audit regression tests: registry, fingerprints, publish edges."""

import ast
import copy
import re
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))

from lib import dataset
from lib.registry import (
    Registry,
    check_fingerprint_files,
    compute_code_fingerprint,
    validate,
)


class RegistryAuditTests(unittest.TestCase):
    def setUp(self):
        self.registry = Registry()

    def test_code_fingerprint_closure_list_is_current(self):
        # Fingerprints are derived, never stored in the registry;
        # only the generated closure file list build.rs hashes
        # must stay current. Content edits alone do not demand
        # regeneration (digests are the packaging gate's check).
        for script in self.registry.data["scripts"]:
            self.assertNotIn("code_fingerprint", script, script["id"])
            fingerprint = compute_code_fingerprint(
                self.registry.data, script["id"]
            )
            self.assertEqual(len(fingerprint), 64, script["id"])
        self.assertEqual(check_fingerprint_files(digests=False), [])

    def test_fingerprint_paths_are_posix_on_every_platform(self):
        # Windows str(Path) uses backslashes; hashing that made every
        # stored fingerprint mismatch on windows-2022 CI.
        source = (BASE / "lib/registry.py").read_text(encoding="utf-8")
        self.assertNotIn("str(path.relative_to(root))", source)
        self.assertIn("path.relative_to(root).as_posix()", source)

    def test_stage_tool_flags_are_accepted_by_tools(self):
        # A literal --flag stages passes that the tool's argparse
        # rejects kills the section with exit 2 in packaged imports.
        stages = ast.parse((BASE / "lib/stages.py").read_text(encoding="utf-8"))
        calls = {}
        for node in ast.walk(stages):
            if not isinstance(node, ast.Call) or not node.args:
                continue
            first = node.args[0]
            if not (isinstance(first, ast.Constant) and isinstance(first.value, str)
                    and first.value.endswith(".py")):
                continue
            flags = calls.setdefault(first.value, set())
            for arg in node.args[1:]:
                if isinstance(arg, ast.Constant) and isinstance(arg.value, str) \
                        and arg.value.startswith("--"):
                    flags.add(arg.value)
        self.assertTrue(calls)
        for tool, flags in sorted(calls.items()):
            source = (BASE.parent / "tools" / tool).read_text(encoding="utf-8")
            accepted = set(re.findall(r"--[a-z][a-z0-9-]*", source))
            accepted |= {"--" + name for name in re.findall(r'"([a-z][a-z0-9-]*)"', source)}
            self.assertLessEqual(flags, accepted, f"{tool}: {flags - accepted}")

    def test_validation_rejects_registry_typos(self):
        mutations = [
            lambda r: r["checkboxes"][0]["sections"].append("nope"),
            lambda r: r["basic_cards"].__setitem__("crafting", ["nope"]),
            lambda r: r["basic_presets"]["standard"]["sections"].append("nope"),
            lambda r: r["scripts"][0].__setitem__("resource", "gpu"),
            lambda r: r["scripts"][0].__setitem__("path", "importer/scripts/other.py"),
            lambda r: r["scripts"][0]["estimate"].__setitem__("basis", "guessed"),
            lambda r: r["scripts"][0]["estimate"].__setitem__("seconds", -1),
            lambda r: r["sections"][0].__setitem__("intermediates", []),
            lambda r: r["sections"][0].__setitem__("requires", ["world"]),
            lambda r: r["checkboxes"][0]["artifacts"].append(
                {"kind": "mesh-depth", "id": "full-1m"}
            ),
        ]
        for mutate in mutations:
            data = copy.deepcopy(self.registry.data)
            mutate(data)
            with self.assertRaises(ValueError):
                validate(data)

    def test_exact_artifact_dependencies_are_external_not_dropped(self):
        expanded = self.registry.expand_selection(
            {"artifacts": [{"kind": "mapping", "id": "full-1m"}]},
            "subnautica",
            exact_artifacts=True,
        )
        nodes = {n["id"]: n for n in self.registry.script_plan(expanded)}
        mapping = nodes["artifact:mapping:full-1m"]
        self.assertEqual(
            sorted(mapping["external_depends_on"]),
            ["artifact:mesh:full-1m", "artifact:palette:palette"],
        )

    def test_estimate_golden_standard_with_cards(self):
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
        estimate = self.registry.estimate(expanded)
        self.assertEqual(estimate["bytes"], 5154180950)
        self.assertEqual(estimate["seconds"], 400.0)
        self.assertFalse(estimate["unknown"])
        imported = self.registry.estimate(
            expanded, imported=set(expanded["sections"])
        )
        # Imported sections pull in no intermediates; artifacts remain.
        self.assertLess(imported["bytes"], estimate["bytes"])


class DatasetAuditTests(unittest.TestCase):
    def test_zero_byte_output_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            staging = root / "staging"
            staging.mkdir()
            (staging / "recipes.json").write_bytes(b"")
            section = {"key": "recipes", "files": ["recipes.json"]}
            with self.assertRaises(ValueError):
                dataset.publish_section(
                    root / "data",
                    section,
                    staging,
                    game_id="subnautica",
                    source_fingerprint="fp",
                    script_id="extract_recipes",
                    fingerprint="x",
                    code_fingerprint="a" * 64,
                )

    def test_cross_device_replace_falls_back_to_copy(self):
        import errno
        import os

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "source"
            source.mkdir()
            (source / "file.bin").write_bytes(b"data")
            target = root / "target"
            real_replace = os.replace
            calls = {"count": 0}

            def flaky(src, dst):
                calls["count"] += 1
                if calls["count"] == 1:
                    raise OSError(errno.EXDEV, "cross-device")
                return real_replace(src, dst)

            with patch.object(dataset.os, "replace", flaky):
                dataset.replace_with_retry(source, target)
            self.assertEqual((target / "file.bin").read_bytes(), b"data")
            self.assertFalse(source.exists())

    def test_legacy_gate_counts_bin_only_folder(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "objects.bin").write_bytes(b"x")
            self.assertEqual(dataset.gate(root, "subnautica"), "legacy")

    def test_status_stale_without_code_fingerprint(self):
        registry = Registry()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dataset.ensure_root_manifest(root, "subnautica", "fp")
            staging = root / "staging"
            staging.mkdir()
            (staging / "recipes.json").write_text("[]", encoding="utf-8")
            section = registry.sections["recipes"]
            dataset.publish_section(
                root,
                section,
                staging,
                game_id="subnautica",
                source_fingerprint="fp",
                script_id=section["script"],
                fingerprint="x",
                code_fingerprint=None,
            )
            statuses = dataset.all_statuses(root, registry, "subnautica")
            self.assertEqual(statuses["recipes"]["status"], "stale")
            self.assertEqual(statuses["recipes"]["reason"], "script-updated")


class PublishStatusE2ETests(unittest.TestCase):
    """Synthetic fixture: publish, status, tamper, concurrency."""

    def _publish(self, root, registry, key, content):
        section = registry.sections[key]
        staging = root / f"staging-{key}"
        staging.mkdir(exist_ok=True)
        for name in section["files"]:
            target = staging / name
            if "." not in name:
                target.mkdir(exist_ok=True)
                (target / "data.bin").write_bytes(content)
            else:
                target.write_bytes(content)
        script = registry.scripts[section["script"]]
        dataset.publish_section(
            root, section, staging, game_id="subnautica",
            source_fingerprint="fp", script_id=section["script"],
            fingerprint="x", code_fingerprint=registry.code_fingerprint(script["id"]),
        )

    def test_publish_status_tamper_cycle(self):
        registry = Registry()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dataset.ensure_root_manifest(root, "subnautica", "fp")
            self._publish(root, registry, "recipes", b"[1]")
            statuses = dataset.all_statuses(root, registry, "subnautica")
            self.assertEqual(statuses["recipes"]["status"], "imported")
            (dataset.section_dir(root, "recipes") / "recipes.json").write_bytes(b"[2]")
            statuses = dataset.all_statuses(root, registry, "subnautica")
            self.assertEqual(statuses["recipes"]["status"], "stale")

    def test_concurrent_publish_distinct_sections(self):
        import threading

        registry = Registry()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dataset.ensure_root_manifest(root, "subnautica", "fp")
            keys = ["recipes", "command-rules", "event-entries"]
            threads = [
                threading.Thread(
                    target=self._publish, args=(root, registry, key, b"{}")
                )
                for key in keys
            ]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join()
            statuses = dataset.all_statuses(root, registry, "subnautica")
            for key in keys:
                self.assertEqual(statuses[key]["status"], "imported", key)

    def test_seed_only_current_generation(self):
        from lib.context import ImportContext

        registry = Registry()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "data"
            output.mkdir()
            dataset.ensure_root_manifest(output, "subnautica", "fp")
            self._publish(output, registry, "recipes", b"[1]")
            # Stale-generation section must not seed context.
            section = registry.sections["command-rules"]
            staging = root / "staging-stale"
            staging.mkdir()
            for name in section["files"]:
                (staging / name).write_bytes(b"{}")
            dataset.publish_section(
                output, section, staging, game_id="subnautica",
                source_fingerprint="old-fp", script_id=section["script"],
                fingerprint="x", code_fingerprint="b" * 64,
            )
            context = ImportContext(
                {
                    "game_id": "subnautica",
                    "output": str(output),
                    "scratch": str(root / "scratch"),
                    "source_fingerprint": "fp",
                }
            )
            from types import SimpleNamespace

            context._importer = SimpleNamespace(build=root / "scratch/build")
            context.seed_build_data()
            build_data = root / "scratch/build/data"
            seeded = {path.name for path in build_data.iterdir()}
            self.assertIn("recipes.json", seeded)
            for name in section["files"]:
                self.assertNotIn(name, seeded)


class ConciseFailureTests(unittest.TestCase):
    def test_golden_cases(self):
        import fs_ops

        cases = [
            ("exit -1073741502", "Import failed: Windows helper startup failed (DLL initialisation)"),
            ("Also Required data failed to import: boom", "Required data failed to import"),
            ("", "Import failed"),
        ]
        for message, expected in cases:
            self.assertEqual(fs_ops.concise_failure_message(message), expected)


if __name__ == "__main__":
    unittest.main()
