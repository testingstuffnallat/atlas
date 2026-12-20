from test_support import data_file, evidence_file
from pathlib import Path
import json, os, shutil, subprocess, tempfile, struct, unittest, array, sys
from build_small_caves import group
from game_profile import profile_for_id

NAMES = list(profile_for_id("subnautica").small_cave_names)

BASE = Path(__file__).resolve().parents[1]


class SmallCavesTests(unittest.TestCase):
    def test_family_labels_do_not_reclassify_main_caves(self):
        self.assertEqual(group("DeepGrandReef_Ground"), 1)
        self.assertEqual(group("SparseReef_DeepWall"), 2)
        self.assertEqual(group("SparseReef_CaveFloor"), 10)
        self.assertEqual(group("Mountains_IslandCaveFloor"), 13)
        for name in [
            "JellyshroomCaves_CaveFloor",
            "LostRiver_Corridor_Ground",
            "SkeletonCave_Ground",
            "BonesField_Cave_Ground",
            "InactiveLavaZone_Chamber_Floor",
            "ActiveLavaZone_Chamber_Floor",
        ]:
            self.assertEqual(group(name), 0)

    def test_sampled_evidence_has_every_displayed_family(self):
        report = json.loads((data_file("small-caves-report.json")).read_text())
        self.assertEqual(report["names"], NAMES)
        self.assertTrue(all(v > 0 for v in report["interval_counts"].values()))
        self.assertGreater(report["open_floor_pixels"]["Sparse Reef Deep"], 0)

    def test_overlapping_caves_follow_authored_tags_at_their_own_height(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            compiler = next(
                (shutil.which(c) for c in ("clang++", "g++", "c++") if shutil.which(c)),
                None,
            )
            if compiler is None:
                self.skipTest("C++17 compiler unavailable")
            binary = root / ("classify.exe" if os.name == "nt" else "classify")
            subprocess.run(
                [
                    compiler,
                    "-O2",
                    "-std=c++17",
                    str(BASE / "tools/build_small_caves.cpp"),
                    "-o",
                    str(binary),
                ],
                check=True,
            )
            offsets = array.array("I", [0]) * 1048577
            for i in range(1026, len(offsets)):
                offsets[i] = 2
            (root / "cave-interval-offsets.bin").write_bytes(offsets.tobytes())
            (root / "cave-intervals.bin").write_bytes(
                struct.pack("<ffff", -200, -150, -100, -80)
            )
            surface = array.array("f", [float("nan")]) * 1048576
            surface[1025] = -100
            (root / "depth-surface.bin").write_bytes(surface.tobytes())
            (root / "slots.bin").write_bytes(
                struct.pack("<fffIIfI", -2042, -98, -2042, 1020, 1, 1, 0)
                + struct.pack("<fffIIfI", -2042, -198, -2042, 211, 1, 1, 0)
            )
            (root / "labels").write_text("1020 2\n211 4\n")
            (root / "batches").write_text("")
            subprocess.run(
                [str(binary), str(root), str(root / "labels"), str(root / "batches")],
                check=True,
            )
            self.assertEqual(
                (root / "small-cave-groups.bin").read_bytes(), bytes([4, 2])
            )
            self.assertEqual(
                (root / "small-cave-surface-groups.bin").read_bytes()[1025], 2
            )


if __name__ == "__main__":
    unittest.main()
