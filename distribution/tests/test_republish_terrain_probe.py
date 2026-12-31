import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest import mock

BASE = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "republish_terrain_probe", BASE / "republish_terrain_probe.py"
)
r = importlib.util.module_from_spec(spec)
spec.loader.exec_module(r)


def make_managed(path: Path) -> Path:
    path.mkdir(parents=True)
    for name in r.REQUIRED_ASSEMBLIES:
        (path / name).write_bytes(b"dll")
    return path


def make_mac_game(common: Path, folder: str, app: str) -> Path:
    return make_managed(
        common / folder / app / "Contents" / "Resources" / "Data" / "Managed"
    )


def make_windows_game(common: Path, folder: str, data: str) -> Path:
    return make_managed(common / folder / data / "Managed")


class DetectionTests(unittest.TestCase):
    def test_detects_mac_layouts_and_ignores_other_unity_games(self):
        with tempfile.TemporaryDirectory() as t:
            common = Path(t) / "steamapps" / "common"
            sn = make_mac_game(common, "Subnautica", "Subnautica.app")
            bz = make_mac_game(common, "SubnauticaZero", "SubnauticaZero.app")
            # Decoy Unity games with perfectly usable Managed folders.
            make_mac_game(common, "OtherUnityGame", "OtherUnityGame.app")
            make_windows_game(common, "SubnauticaClone", "SubnauticaClone_Data")
            make_windows_game(common, "SubnauticaZero2", "SubnauticaZero2_Data")
            found, searched = r.detect_managed([Path(t) / "steamapps"])
            self.assertEqual(found, {"subnautica": sn, "below-zero": bz})
            self.assertTrue(
                all(
                    path.name in ("Subnautica", "SubnauticaZero", "Subnautica Expansion")
                    for path in searched
                )
            )

    def test_detects_windows_and_linux_layouts(self):
        with tempfile.TemporaryDirectory() as t:
            common = Path(t) / "steamapps" / "common"
            sn = make_windows_game(common, "Subnautica", "Subnautica_Data")
            bz = make_windows_game(common, "SubnauticaZero", "SubnauticaZero_Data")
            found, _ = r.detect_managed([Path(t) / "steamapps"])
            self.assertEqual(found, {"subnautica": sn, "below-zero": bz})

    def test_incomplete_managed_folder_is_not_usable(self):
        with tempfile.TemporaryDirectory() as t:
            common = Path(t) / "steamapps" / "common"
            managed = common / "Subnautica" / "Subnautica_Data" / "Managed"
            managed.mkdir(parents=True)
            (managed / "UnityEngine.dll").write_bytes(b"dll")
            found, searched = r.detect_managed([Path(t) / "steamapps"])
            self.assertEqual(found, {})
            self.assertIn(common / "Subnautica", searched)

    def test_second_library_is_searched(self):
        with tempfile.TemporaryDirectory() as t:
            first = Path(t) / "one" / "steamapps"
            second = Path(t) / "two" / "steamapps"
            (first / "common").mkdir(parents=True)
            sn = make_windows_game(second / "common", "Subnautica", "Subnautica_Data")
            found, _ = r.detect_managed([first, second])
            self.assertEqual(found["subnautica"], sn)

    def test_libraryfolders_parsing(self):
        modern = (
            '"libraryfolders"\n{\n'
            '  "0" { "path" "C:\\\\Program Files (x86)\\\\Steam" }\n'
            '  "1" { "path" "D:\\\\SteamLibrary" }\n}\n'
        )
        self.assertEqual(
            [str(path).replace("\\", "/") for path in r.parse_libraryfolders(modern)],
            ["C:/Program Files (x86)/Steam", "D:/SteamLibrary"],
        )
        legacy = '"LibraryFolders"\n{\n  "1"  "E:\\\\SteamLibrary"\n}\n'
        self.assertEqual(
            [str(path).replace("\\", "/") for path in r.parse_libraryfolders(legacy)],
            ["E:/SteamLibrary"],
        )

    def test_steam_libraries_includes_vdf_entries(self):
        with tempfile.TemporaryDirectory() as t:
            home = Path(t)
            steamapps = (
                home
                / "Library"
                / "Application Support"
                / "Steam"
                / "steamapps"
            )
            steamapps.mkdir(parents=True)
            other = home / "ExternalLibrary"
            (steamapps / "libraryfolders.vdf").write_text(
                f'"libraryfolders" {{ "1" {{ "path" "{other}" }} }}'
            )
            libraries = r.steam_libraries(home=home, platform="darwin")
            self.assertIn(steamapps, libraries)
            self.assertIn(other / "steamapps", libraries)

    def test_epic_then_discord_after_steam(self):
        with tempfile.TemporaryDirectory() as t:
            home = Path(t)
            # No Steam install; valid Below Zero in both Epic and
            # Discord defaults (Windows layout via env roots).
            epic = home / "Program Files" / "Epic Games"
            bz = make_windows_game(epic, "SubnauticaBelowZero", "SubnauticaZero_Data")
            local = home / "AppData" / "Local"
            make_windows_game(
                local / "DiscordGames", "Subnautica Below Zero", "SubnauticaZero_Data"
            )
            make_windows_game(
                home / "Desktop", "Subnautica", "Subnautica_Data"
            )
            with mock.patch.dict(
                r.os.environ,
                {
                    "ProgramFiles": str(home / "Program Files"),
                    "LOCALAPPDATA": str(local),
                },
                clear=False,
            ):
                r.os.environ.pop("ProgramFiles(x86)", None)
                r.os.environ.pop("USERPROFILE", None)
                found, searched = r.detect_managed(
                    [home / "Steam" / "steamapps"], home=home, platform="win32"
                )
            self.assertEqual(found, {"below-zero": bz})
            self.assertFalse(any("Desktop" in str(path) for path in searched))
            epic_at = next(
                i for i, path in enumerate(searched) if "Epic Games" in str(path)
            )
            discord_at = next(
                i for i, path in enumerate(searched) if "DiscordGames" in str(path)
            )
            # Searched is per game (Subnautica, then Below Zero);
            # compare within the Below Zero segment.
            steam_at = max(
                i
                for i, path in enumerate(searched)
                if "steamapps" in str(path) and i < epic_at
            )
            self.assertLess(steam_at, epic_at)
            self.assertLess(epic_at, discord_at)

    def test_override_accepts_managed_or_install_root(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t) / "Subnautica"
            managed = make_windows_game(Path(t), "Subnautica", "Subnautica_Data")
            game = r.GAMES["subnautica"]
            self.assertEqual(r.resolve_override(str(managed), game), managed)
            self.assertEqual(r.resolve_override(str(root), game), managed)
            with self.assertRaises(SystemExit):
                r.resolve_override(str(Path(t) / "nope"), game)


class PublishTests(unittest.TestCase):
    def test_publish_commands(self):
        managed = Path("/games/Subnautica_Data/Managed")
        sn = r.publish_command("dotnet", r.GAMES["subnautica"], managed, Path("/out"))
        self.assertEqual(
            sn,
            [
                "dotnet",
                "publish",
                str(r.PROJECT),
                "-c",
                "Release",
                f"-p:GameManaged={managed}",
                "-p:DebugType=none",
                "-p:DebugSymbols=false",
                "-o",
                str(Path("/out")),
            ],
        )
        bz = r.publish_command(
            "dotnet", r.GAMES["below-zero"], managed, Path("/out/below-zero")
        )
        self.assertIn("-p:GameProfile=BelowZero", bz)
        self.assertEqual(bz[-2:], ["-o", str(Path("/out/below-zero"))])

    def test_publish_game_cleans_stale_and_verifies_output(self):
        with tempfile.TemporaryDirectory() as t:
            published = Path(t) / "published"
            below_zero = published / "below-zero"
            below_zero.mkdir(parents=True)
            (below_zero / "keep.txt").write_text("keep")
            (published / "stale.dll").write_bytes(b"stale")
            game = dict(r.GAMES["subnautica"], output=published)

            def fake_run(command, check=False):
                for name in r.EXPECTED_OUTPUT:
                    (published / name).write_bytes(b"out")
                return mock.Mock(returncode=0)

            with mock.patch.object(r, "PUBLISHED", published):
                r.publish_game("dotnet", game, Path("/managed"), run=fake_run)
            self.assertFalse((published / "stale.dll").exists())
            self.assertTrue((below_zero / "keep.txt").exists())

    def test_publish_both_profiles_strips_pdb_each_time(self):
        # Regression: the SDK emitted TerrainProbe.pdb on every publish,
        # verification failed after Subnautica, and Below Zero was never
        # attempted. Deleting the .pdb between runs could not help
        # because the next Subnautica publish regenerated it.
        with tempfile.TemporaryDirectory() as t:
            published = Path(t) / "published"
            games = {
                "subnautica": dict(r.GAMES["subnautica"], output=published),
                "below-zero": dict(
                    r.GAMES["below-zero"], output=published / "below-zero"
                ),
            }

            def fake_run(command, check=False):
                output = Path(command[command.index("-o") + 1])
                for name in (*r.EXPECTED_OUTPUT, "TerrainProbe.pdb"):
                    (output / name).write_bytes(b"out")
                return mock.Mock(returncode=0)

            with mock.patch.object(r, "PUBLISHED", published):
                for game in games.values():
                    r.publish_game("dotnet", game, Path("/managed"), run=fake_run)

            self.assertEqual(
                sorted(child.name for child in published.iterdir()),
                sorted((*r.EXPECTED_OUTPUT, "below-zero")),
            )
            self.assertEqual(
                sorted(child.name for child in (published / "below-zero").iterdir()),
                sorted(r.EXPECTED_OUTPUT),
            )

    def test_main_attempts_below_zero_even_if_subnautica_fails(self):
        found = {
            "subnautica": Path("/sn/Managed"),
            "below-zero": Path("/bz/Managed"),
        }
        attempted = []

        def fake_publish(dotnet, game, managed):
            attempted.append(game["label"])
            if game["label"] == "Subnautica":
                raise SystemExit("Subnautica: boom")

        with (
            mock.patch.object(r, "detect_managed", return_value=(found, [])),
            mock.patch.object(r, "check_dotnet", return_value="dotnet"),
            mock.patch.object(r, "publish_game", side_effect=fake_publish),
        ):
            with self.assertRaises(SystemExit):
                r.main(["--require-both"])
        self.assertEqual(attempted, ["Subnautica", "Below Zero"])

    def test_verify_output_rejects_game_assemblies(self):
        with tempfile.TemporaryDirectory() as t:
            output = Path(t)
            for name in r.EXPECTED_OUTPUT:
                (output / name).write_bytes(b"out")
            (output / "UnityEngine.dll").write_bytes(b"game")
            with self.assertRaises(SystemExit):
                r.verify_output(output, r.GAMES["subnautica"])

    def test_clean_output_refuses_outside_published(self):
        with tempfile.TemporaryDirectory() as t:
            with mock.patch.object(r, "PUBLISHED", Path(t) / "published"):
                with self.assertRaises(SystemExit):
                    r.clean_output(Path(t) / "elsewhere")

    def test_check_dotnet_requires_sdk_8(self):
        def fake_run(command, capture_output, text, check):
            return mock.Mock(stdout="7.0.100 [/usr/share/dotnet/sdk]\n")

        with mock.patch.object(r.shutil, "which", return_value="dotnet"):
            with self.assertRaises(SystemExit):
                r.check_dotnet(run=fake_run)

        def ok_run(command, capture_output, text, check):
            return mock.Mock(stdout="8.0.100 [/usr/share/dotnet/sdk]\n")

        with mock.patch.object(r.shutil, "which", return_value="dotnet"):
            self.assertEqual(r.check_dotnet(run=ok_run), "dotnet")


if __name__ == "__main__":
    unittest.main()
