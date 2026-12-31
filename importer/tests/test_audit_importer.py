"""Audit regression tests: registry, fingerprints, publish edges."""

import copy
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))

from lib import dataset
from lib.registry import Registry, compute_code_fingerprint, validate


class RegistryAuditTests(unittest.TestCase):
    def setUp(self):
        self.registry = Registry()

    def test_code_fingerprints_match_extractor_closure(self):
        for script in self.registry.data["scripts"]:
            self.assertEqual(
                script["code_fingerprint"],
                compute_code_fingerprint(self.registry.data, script["id"]),
                script["id"],
            )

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


if __name__ == "__main__":
    unittest.main()
