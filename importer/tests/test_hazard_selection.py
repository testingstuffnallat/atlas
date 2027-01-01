"""Synthetic regression tests for AssetStudio descriptor/component name collisions."""

import importlib.util, sys, tempfile, unittest
from pathlib import Path

TOOLS = Path(__file__).resolve().parents[2] / "tools"
sys.path.insert(0, str(TOOLS))
spec = importlib.util.spec_from_file_location(
    "hazards", TOOLS / "extract_aurora_hazards.py"
)
hazards = importlib.util.module_from_spec(spec)
spec.loader.exec_module(hazards)


class HazardSelectionTests(unittest.TestCase):
    def test_descriptor_does_not_hide_suffixed_component(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "DamagePlayerInRadius.txt").write_text(
                '{"m_ClassName":"DamagePlayerInRadius"}'
            )
            expected = root / "DamagePlayerInRadius_#42.txt"
            expected.write_bytes(
                b"MonoBehaviour Base\r\n\tfloat damageAmount = 7\r\n\tfloat updateInterval = 2\r\n"
            )
            file, text = hazards.component_dump(
                root, "DamagePlayerInRadius", ["damageAmount", "updateInterval"]
            )
            self.assertEqual(file, expected)
            self.assertEqual(hazards.scalar(text, "damageAmount"), 7)

    def test_retry_duplicates_with_identical_contents_are_equivalent(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for suffix in ["", "_#42"]:
                (root / f"LeakingRadiation{suffix}.txt").write_text(
                    "MonoBehaviour Base\n float kStartRadius = 12\n"
                )
            self.assertEqual(
                hazards.scalar(
                    hazards.component_dump(root, "LeakingRadiation", ["kStartRadius"])[
                        1
                    ],
                    "kStartRadius",
                ),
                12,
            )

    def test_unsuffixed_component_is_supported(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            expected = root / "PlayerDistanceTracker.txt"
            expected.write_text("MonoBehaviour Base\n float maxDistance = 12\n")
            self.assertEqual(
                hazards.component_dump(root, "PlayerDistanceTracker", ["maxDistance"])[
                    0
                ],
                expected,
            )

    def test_missing_and_ambiguous_components_fail_clearly(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            with self.assertRaisesRegex(ValueError, "found 0"):
                hazards.component_dump(root, "Tracker", ["maxDistance"])
            for index, suffix in enumerate(["", "_#1"]):
                (root / f"Tracker{suffix}.txt").write_text(
                    f"MonoBehaviour Base\n float maxDistance = {12 + index}\n"
                )
            with self.assertRaisesRegex(ValueError, "found 2"):
                hazards.component_dump(root, "Tracker", ["maxDistance"])


SPAWN_TEXT = (
    "MonoBehaviour Base\n"
    "\tPPtr<GameObject> m_GameObject\n"
    "\t\tint m_FileID = 0\n"
    "\t\tSInt64 m_PathID = 18\n"
    "\tbool keepScale = True\n"
)


class SpawnSelectionTests(unittest.TestCase):
    def test_identical_spawn_duplicates_are_equivalent(self):
        # Regression: a real Aurora dump held the GO18 PrefabSpawn
        # twice under chunk-local names with identical contents, and
        # hazards extraction failed on the count alone.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for name in ["PrefabSpawn (11).txt", "PrefabSpawn_#14400.txt"]:
                (root / name).write_text(SPAWN_TEXT)
            # A different GameObject's spawn is not a match.
            (root / "PrefabSpawn (12).txt").write_text(
                SPAWN_TEXT.replace("m_PathID = 18", "m_PathID = 19")
            )
            file, text = hazards.spawn_dump(root)
            self.assertEqual(text, SPAWN_TEXT)
            self.assertIn(
                file.name,
                ["PrefabSpawn (11).txt", "PrefabSpawn_#14400.txt"],
            )

    def test_distinct_spawn_duplicates_fail_clearly(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "PrefabSpawn.txt").write_text(SPAWN_TEXT)
            (root / "PrefabSpawn (11).txt").write_text(
                SPAWN_TEXT.replace("keepScale = True", "keepScale = False")
            )
            with self.assertRaisesRegex(
                ValueError, r"found 2 distinct: .*PrefabSpawn"
            ):
                hazards.spawn_dump(root)

    def test_missing_spawn_fails_clearly(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "PrefabSpawn.txt").write_text(
                SPAWN_TEXT.replace("m_PathID = 18", "m_PathID = 19")
            )
            with self.assertRaisesRegex(ValueError, "found 0 distinct: none"):
                hazards.spawn_dump(root)


if __name__ == "__main__":
    unittest.main()
