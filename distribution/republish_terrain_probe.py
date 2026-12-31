#!/usr/bin/env python3
"""Republish TerrainProbe locally from the installed Subnautica games.

Source builds check importer/TerrainProbe/published/ against its source
(stamp hash, then mtime) and refuse a stale helper, so after pulling
TerrainProbe source changes, run this from anywhere:

    python3 distribution/republish_terrain_probe.py

It finds the Subnautica and SubnauticaZero installs, checking Steam
(default roots and registered libraries), then Epic, then Discord
default locations, exact game folder names only so other Unity games
are never picked up. It builds both profiles
with the .NET SDK, and verifies each output folder contains only the three
authored TerrainProbe files. Game assemblies are compile-time references
only and are never copied into published/.
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
PROJECT = REPO / "importer" / "TerrainProbe"
PUBLISHED = PROJECT / "published"

# Exact install folder names per launcher. Matching these (and only
# these) is what keeps other Unity games out: a neighbouring game with
# its own Managed folder is never considered.
GAMES = {
    "subnautica": {
        "label": "Subnautica",
        "folder": "Subnautica",
        "app": "Subnautica.app",
        "data": "Subnautica_Data",
        "profile": None,
        "output": PUBLISHED,
    },
    "below-zero": {
        "label": "Below Zero",
        "folder": "SubnauticaZero",
        "app": "SubnauticaZero.app",
        "data": "SubnauticaZero_Data",
        "profile": "BelowZero",
        "output": PUBLISHED / "below-zero",
    },
}

# Assemblies TerrainProbe.csproj references; a Managed folder without all
# three is not a usable install of the game.
REQUIRED_ASSEMBLIES = (
    "Assembly-CSharp-firstpass.dll",
    "UnityEngine.CoreModule.dll",
    "UnityEngine.dll",
)

sys.path.insert(0, str(Path(__file__).resolve().parent))
from bootstrap_tools import (  # noqa: E402
    HELPER_STAMP_NAME,
    TERRAIN_HELPER_FILES,
    helper_source_files,
    write_helper_stamp,
)

EXPECTED_OUTPUT = TERRAIN_HELPER_FILES

# Some SDKs emit debug symbols next to the dll despite the publish flags
# below. They are authored build output, not game assemblies, so strip
# them instead of failing verification. Failing here used to abort the
# run after Subnautica and before Below Zero was ever attempted, and
# deleting the .pdb by hand did not help: the next run's Subnautica
# publish simply regenerated it and failed again.
STRIPPED_OUTPUT = ("TerrainProbe.pdb",)


def managed_candidates(game_root: Path, game: dict) -> list[Path]:
    """Managed folder layouts inside one exact game install folder."""
    return [
        # macOS Steam: Subnautica/Subnautica.app/Contents/Resources/Data/Managed
        game_root / game["app"] / "Contents" / "Resources" / "Data" / "Managed",
        # Windows/Linux Steam: Subnautica/Subnautica_Data/Managed
        game_root / game["data"] / "Managed",
    ]


def is_usable_managed(path: Path) -> bool:
    return path.is_dir() and all(
        (path / name).is_file() for name in REQUIRED_ASSEMBLIES
    )


def find_managed_in(game_root: Path, game: dict) -> Path | None:
    for candidate in managed_candidates(game_root, game):
        if is_usable_managed(candidate):
            return candidate
    return None


def steam_roots(home: Path | None = None, platform: str | None = None) -> list[Path]:
    """Default Steam install roots for this platform (may not exist)."""
    home = home or Path.home()
    platform = platform or sys.platform
    if platform == "darwin":
        return [home / "Library" / "Application Support" / "Steam"]
    if platform == "win32":
        roots = []
        for env in ("ProgramFiles(x86)", "ProgramFiles"):
            if os.environ.get(env):
                roots.append(Path(os.environ[env]) / "Steam")
        roots.append(Path("C:/Program Files (x86)/Steam"))
        return roots
    roots = []
    if os.environ.get("XDG_DATA_HOME"):
        roots.append(Path(os.environ["XDG_DATA_HOME"]) / "Steam")
    roots += [
        home / ".local" / "share" / "Steam",
        home / ".steam" / "steam",
        home / ".steam" / "root",
        home / ".var" / "app" / "com.valvesoftware.Steam" / ".local" / "share" / "Steam",
        home / "snap" / "steam" / "common" / ".local" / "share" / "Steam",
    ]
    return list(dict.fromkeys(roots))


def parse_libraryfolders(vdf_text: str) -> list[Path]:
    """Library root paths from a libraryfolders.vdf (both old and new formats)."""
    roots = []
    for value in re.findall(r'"path"\s+"([^"\n]+)"', vdf_text):
        roots.append(Path(value.replace("\\\\", "\\")))
    if not roots:
        # Legacy format: "1"  "D:\\SteamLibrary" entries.
        for value in re.findall(r'"\d+"\s+"([^"\n]+)"', vdf_text):
            if "steam" in value.lower():
                roots.append(Path(value.replace("\\\\", "\\")))
    return roots


def steam_libraries(
    home: Path | None = None, platform: str | None = None
) -> list[Path]:
    """All steamapps directories: defaults plus libraryfolders.vdf entries."""
    libraries: list[Path] = []
    for root in steam_roots(home, platform):
        steamapps = root / "steamapps"
        libraries.append(steamapps)
        for vdf in (steamapps / "libraryfolders.vdf", root / "config" / "libraryfolders.vdf"):
            if vdf.is_file():
                try:
                    text = vdf.read_text(encoding="utf-8-sig", errors="replace")
                except OSError:
                    continue
                for library in parse_libraryfolders(text):
                    libraries.append(library / "steamapps")
    # Deduplicate, preserving order.
    return list(dict.fromkeys(libraries))


def install_folder_names(game_key: str, launcher: str) -> tuple[str, ...]:
    """Exact install folder names a launcher uses for one game."""
    if game_key == "subnautica":
        return ("Subnautica",)
    if launcher == "steam":
        return ("SubnauticaZero", "Subnautica Expansion")
    if launcher == "epic":
        return ("SubnauticaBelowZero", "Subnautica Below Zero", "SubnauticaZero")
    return ("Subnautica Below Zero", "SubnauticaBelowZero", "SubnauticaZero")


def epic_roots(home: Path, platform: str) -> list[Path]:
    """Default Epic folders directly containing game folders.

    Linux has no official Epic launcher, so the Heroic client's
    default (~/Games/Heroic, and its Flatpak variant) stands in;
    Heroic's macOS default is the same folder.
    """
    if platform == "darwin":
        return [
            Path("/Users/Shared/Epic Games"),
            home / "Library" / "Application Support" / "Epic Games",
            home / "Games" / "Heroic",
        ]
    if platform == "win32":
        roots = []
        for env in ("ProgramFiles", "ProgramFiles(x86)"):
            if os.environ.get(env):
                roots.append(Path(os.environ[env]) / "Epic Games")
        return roots
    return [
        home / "Games" / "Heroic",
        home / ".var" / "app" / "com.heroicgameslauncher.hgl" / "Games" / "Heroic",
    ]


def discord_roots(home: Path, platform: str) -> list[Path]:
    r"""Default Discord store folders. The Discord store shipped on
    Windows (%LOCALAPPDATA%\DiscordGames) and macOS
    (/Applications/DiscordGames); it had no Linux default."""
    if platform == "darwin":
        return [Path("/Applications/DiscordGames")]
    if platform == "win32":
        roots = []
        if os.environ.get("LOCALAPPDATA"):
            roots.append(Path(os.environ["LOCALAPPDATA"]) / "DiscordGames")
        if os.environ.get("USERPROFILE"):
            roots.append(
                Path(os.environ["USERPROFILE"]) / "AppData" / "Local" / "DiscordGames"
            )
        return list(dict.fromkeys(roots))
    return []


def detect_managed(
    libraries: list[Path],
    home: Path | None = None,
    platform: str | None = None,
) -> tuple[dict[str, Path], list[Path]]:
    """Find each game's Managed folder, Steam then Epic then Discord.

    `libraries` are steamapps directories (defaults plus registered
    libraries). Epic and Discord default locations are only checked
    when `home`/`platform` are given, so tests stay deterministic.
    Returns (found, searched_game_roots). Only the exact install
    folder names for each launcher are ever looked inside.
    """
    found: dict[str, Path] = {}
    searched: list[Path] = []
    for key, game in GAMES.items():
        candidates: list[Path] = []
        for library in libraries:
            for name in install_folder_names(key, "steam"):
                candidates.append(library / "common" / name)
        if home is not None and platform is not None:
            for root in epic_roots(home, platform):
                for name in install_folder_names(key, "epic"):
                    candidates.append(root / name)
            for root in discord_roots(home, platform):
                for name in install_folder_names(key, "discord"):
                    candidates.append(root / name)
        for root in dict.fromkeys(candidates):
            searched.append(root)
            managed = find_managed_in(root, game)
            if managed is not None:
                found[key] = managed
                break
    return found, searched


def resolve_override(value: str, game: dict) -> Path:
    """An explicit path may be the Managed folder or the game install root."""
    path = Path(value).expanduser()
    if is_usable_managed(path):
        return path
    managed = find_managed_in(path, game)
    if managed is not None:
        return managed
    raise SystemExit(
        f"{game['label']}: {path} is not a Managed folder containing "
        f"{', '.join(REQUIRED_ASSEMBLIES)}, nor a {game['folder']} install "
        "folder containing one."
    )


def check_dotnet(run=subprocess.run) -> str:
    dotnet = shutil.which("dotnet")
    if not dotnet:
        raise SystemExit(
            "dotnet not found. Install the .NET 8 SDK: "
            "https://dotnet.microsoft.com/download/dotnet/8.0"
        )
    result = run(
        [dotnet, "--list-sdks"], capture_output=True, text=True, check=False
    )
    versions = [
        int(match.group(1))
        for match in re.finditer(r"^(\d+)\.\d+\.\d+", result.stdout, re.MULTILINE)
    ]
    if not versions or max(versions) < 8:
        raise SystemExit(
            "TerrainProbe needs the .NET 8 SDK or newer; "
            f"`dotnet --list-sdks` reported: {result.stdout.strip() or '(none)'}. "
            "Install it from https://dotnet.microsoft.com/download/dotnet/8.0"
        )
    return dotnet


def publish_command(dotnet: str, game: dict, managed: Path, output: Path) -> list[str]:
    command = [
        dotnet,
        "publish",
        str(PROJECT),
        "-c",
        "Release",
        f"-p:GameManaged={managed}",
        # No debug symbols in published/; see STRIPPED_OUTPUT.
        "-p:DebugType=none",
        "-p:DebugSymbols=false",
    ]
    if game["profile"]:
        command.append(f"-p:GameProfile={game['profile']}")
    command += ["-o", str(output)]
    return command


def clean_output(output: Path) -> None:
    """Remove stale outputs, strictly inside the published folders."""
    resolved = output.resolve()
    if PUBLISHED.resolve() not in (resolved, *resolved.parents):
        raise SystemExit(f"Refusing to clean outside {PUBLISHED}: {output}")
    if output.is_dir():
        for child in output.iterdir():
            if child.is_dir() and not child.is_symlink():
                # Keep below-zero/ when cleaning the parent; it is cleaned
                # separately when that profile is published.
                if child.name == "below-zero" and output == PUBLISHED:
                    continue
                shutil.rmtree(child)
            else:
                child.unlink()


def verify_output(output: Path, game: dict) -> None:
    present = sorted(
        child.name
        for child in output.iterdir()
        if child.name not in ("below-zero", HELPER_STAMP_NAME)
    ) if output.is_dir() else []
    if present != sorted(EXPECTED_OUTPUT):
        raise SystemExit(
            f"{game['label']}: expected only {', '.join(EXPECTED_OUTPUT)} in "
            f"{output}, found: {', '.join(present) or '(nothing)'}. "
            "Game assemblies must never be copied into published/."
        )


def publish_game(
    dotnet: str, game: dict, managed: Path, run=subprocess.run
) -> None:
    output = game["output"]
    output.mkdir(parents=True, exist_ok=True)
    clean_output(output)
    command = publish_command(dotnet, game, managed, output)
    print(f"{game['label']}: {' '.join(command)}")
    result = run(command, check=False)
    if result.returncode != 0:
        raise SystemExit(
            f"{game['label']}: dotnet publish failed (exit {result.returncode})."
        )
    for name in STRIPPED_OUTPUT:
        (output / name).unlink(missing_ok=True)
    verify_output(output, game)
    print(f"{game['label']}: published to {output}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Republish TerrainProbe from the installed Subnautica "
        "and SubnauticaZero games into importer/TerrainProbe/published/."
    )
    parser.add_argument(
        "--subnautica-managed",
        metavar="PATH",
        help="Subnautica Managed folder (or install folder) instead of detecting it",
    )
    parser.add_argument(
        "--below-zero-managed",
        metavar="PATH",
        help="Below Zero Managed folder (or install folder) instead of detecting it",
    )
    parser.add_argument(
        "--game-root",
        metavar="PATH",
        help="Steam library root or steamapps folder to search in addition "
        "to the defaults",
    )
    parser.add_argument(
        "--require-both",
        action="store_true",
        help="fail if either game is not found (default: publish what is "
        "found and warn about the rest)",
    )
    args = parser.parse_args(argv)

    libraries = steam_libraries()
    if args.game_root:
        root = Path(args.game_root).expanduser()
        extra = root if root.name == "steamapps" else root / "steamapps"
        libraries.insert(0, extra)

    found, searched = detect_managed(libraries, home=Path.home(), platform=sys.platform)
    overrides = {
        "subnautica": args.subnautica_managed,
        "below-zero": args.below_zero_managed,
    }
    for key, value in overrides.items():
        if value:
            found[key] = resolve_override(value, GAMES[key])

    missing = [key for key in GAMES if key not in found]
    if missing and (args.require_both or len(missing) == len(GAMES)):
        lines = [
            "Could not find a usable Managed folder for: "
            + ", ".join(GAMES[key]["label"] for key in missing),
            "Searched these exact game folders:",
        ]
        lines += [f"  {path}" for path in searched]
        lines.append(
            "Install the game in Steam, Epic or Discord, or pass --subnautica-managed / "
            "--below-zero-managed with the game's Managed folder."
        )
        raise SystemExit("\n".join(lines))
    for key in missing:
        print(
            f"Warning: {GAMES[key]['label']} not found; skipping it. "
            "Its published helper is left as-is.",
            file=sys.stderr,
        )

    dotnet = check_dotnet()
    # Attempt every found game even if one fails, so a Subnautica
    # problem can never silently leave Below Zero unpublished (or the
    # reverse). Failures are reported together at the end.
    failures = []
    for key, game in GAMES.items():
        if key in found:
            print(f"{game['label']}: using {found[key]}")
            try:
                publish_game(dotnet, game, found[key])
            except SystemExit as error:
                failures.append(str(error))
    if failures:
        raise SystemExit("\n".join(failures))
    if not missing:
        # Stamp only a complete pair: a skipped variant may still be
        # stale, and the stamp must not claim otherwise.
        write_helper_stamp(PUBLISHED, helper_source_files(PROJECT))
    print("Done. Source builds will use the republished helper on next import.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
