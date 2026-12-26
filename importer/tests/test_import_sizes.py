"""Measured import-size report tests (synthetic published trees only)."""

import json
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

BASE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(BASE))
import import_sizes


def write(root, relative, size):
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"x" * size)
    return path


class MeasuredImportSizeTests(unittest.TestCase):
    def test_report_measures_options_sections_maps_and_totals(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            # Encyclopedia is a composite checkbox over three catalog
            # sections; each section row must retain its own split.
            write(root, "encyclopedia.json", 100)
            write(root, "encyclopedia-images/a.png", 200)
            write(root, "encyclopedia-images/b.png", 50)
            write(root, "encyclopedia-details.json", 25)
            write(root, "recipes.json", 40)
            write(root, "crafting-icons/icon.png", 60)
            write(root, "events.json", 30)
            write(root, "event-audio/voice.ogg", 70)
            write(root, "manifest.json", 10)
            write(root, "metadata.json", 20)
            profile = root / "map-imports/full-1m"
            write(profile, "profile.json", 999)
            write(profile, "metadata.json", 20)
            write(profile, "mesh3d/tile.bin", 300)
            write(profile, "terrain-colours/tile.png", 400)
            write(profile, "mesh-depth/sidecar.bin", 80)

            report = import_sizes.build_report(
                root,
                SimpleNamespace(id="subnautica"),
                status="complete",
                mode="setup",
                selected_options=("encyclopedia", "crafting", "event-entries", "audio"),
                selected_maps=("full-1m",),
                selected_textures=("full-1m",),
                durations={
                    "encyclopedia": 12.5,
                    "crafting": 3.0,
                    "events": 8.0,
                    "map": 100.0,
                },
                total_seconds=110.0,
            )

            options = {row["key"]: row for row in report["options"]}
            self.assertEqual(options["encyclopedia"]["bytes"], 375)
            self.assertEqual(options["encyclopedia"]["files"], 4)
            self.assertEqual(options["encyclopedia"]["seconds"], 12.5)
            self.assertEqual(options["crafting"]["bytes"], 100)
            self.assertEqual(options["event-entries"]["seconds"], 8.0)
            self.assertIn("not split", options["audio"]["notes"])
            sections = {row["key"]: row for row in report["sections"]}
            self.assertEqual(sections["encyclopedia-images"]["bytes"], 250)
            self.assertEqual(sections["recipes"]["bytes"], 40)

            maps = {row["id"]: row for row in report["maps"]}
            self.assertEqual(maps["full-1m"]["mesh"]["bytes"], 320)
            self.assertEqual(maps["full-1m"]["textures"]["bytes"], 400)
            self.assertEqual(maps["full-1m"]["mesh_depth"]["bytes"], 80)
            self.assertEqual(maps["full-1m"]["total"]["bytes"], 800)
            self.assertEqual(maps["full-1m"]["seconds"], 100.0)

            totals = report["totals"]
            self.assertEqual(totals["core_dataset_excluding_map_profiles"]["bytes"], 605)
            self.assertEqual(totals["map_profiles"]["bytes"], 1799)
            self.assertEqual(totals["dataset"]["bytes"], 2404)
            self.assertEqual(totals["unassigned_core"]["bytes"], 10)
            self.assertTrue(
                any("do not sum" in note for note in report["notes"])
            )

            lines = import_sizes.summary_lines(report)
            machine = next(
                line for line in lines if line.startswith("ATLAS_IMPORT_SIZES_JSON ")
            )
            parsed = json.loads(machine.removeprefix("ATLAS_IMPORT_SIZES_JSON "))
            self.assertEqual(parsed["format"], "atlas-import-sizes/1")
            self.assertEqual(parsed["selected_maps"], ["full-1m"])
            self.assertTrue(any("encyclopedia: 375 bytes" in line for line in lines))
            self.assertTrue(any("map full-1m textures: 400 bytes" in line for line in lines))

    def test_missing_entries_are_reported_not_invented(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            write(root, "recipes.json", 12)
            report = import_sizes.build_report(
                root,
                SimpleNamespace(id="below-zero"),
                selected_options=("crafting",),
            )
            crafting = next(row for row in report["options"] if row["key"] == "crafting")
            self.assertEqual(crafting["bytes"], 12)
            self.assertIn("crafting-icons", crafting["missing_entries"])


    def test_unreadable_entries_flag_undercount_not_exact_total(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            write(root, "recipes.json", 12)
            write(root, "crafting-icons/icon.png", 30)
            real_scandir = import_sizes.os.scandir

            def refusing_scandir(path):
                if Path(path).name == "crafting-icons":
                    raise PermissionError("denied")
                return real_scandir(path)

            import_sizes.os.scandir = refusing_scandir
            try:
                report = import_sizes.build_report(
                    root,
                    SimpleNamespace(id="subnautica"),
                    selected_options=("crafting",),
                )
            finally:
                import_sizes.os.scandir = real_scandir
            crafting = next(
                row for row in report["options"] if row["key"] == "crafting"
            )
            self.assertEqual(crafting["bytes"], 12)
            self.assertTrue(crafting["undercount"])
            self.assertGreater(crafting["unreadable"], 0)
            self.assertTrue(
                any(
                    "undercount" in line
                    for line in import_sizes.summary_lines(report)
                )
            )

if __name__ == "__main__":
    unittest.main()


class DedupeTests(unittest.TestCase):
    def test_measure_entries_does_not_double_count_overlap(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            write(root, "recipes.json", 12)
            measured = import_sizes.measure_entries(
                root, ["recipes.json", "recipes.json"]
            )
            self.assertEqual(measured["bytes"], 12)
            self.assertEqual(measured["files"], 1)
            self.assertEqual(measured["entries"], ["recipes.json"])
