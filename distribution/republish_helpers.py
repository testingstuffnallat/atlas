#!/usr/bin/env python3
"""Republish SchemaProbe and the terrain rasterizers for a source checkout.

Import never compiles anything: packaged releases ship these helpers
prebuilt, and source checkouts must publish them explicitly after pulling
helper source changes. Run from anywhere:

    python3 distribution/republish_helpers.py

SchemaProbe needs the .NET 8 SDK and Mono.Cecil.dll from the AssetStudio
tools Atlas downloads on first import (searched under the usual data
folders, or pass --mono-cecil PATH). Rasterizers need a C++17 compiler.
TerrainProbe has its own script: distribution/republish_terrain_probe.py.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(Path(__file__).resolve().parent))
from bootstrap_tools import (  # noqa: E402
    RASTERIZER_NAMES,
    SCHEMA_PROBE_REQUIRED,
    compiler_command,
    compiler_hint,
    find_cpp_compiler,
    helper_source_files,
    write_helper_stamp,
)


def find_dotnet_sdk() -> str | None:
    candidate = shutil.which("dotnet")
    if not candidate:
        return None
    try:
        output = subprocess.run(
            [candidate, "--list-sdks"], capture_output=True, text=True, timeout=60
        ).stdout
    except (OSError, subprocess.SubprocessError):
        return None
    for line in output.splitlines():
        major = line.strip().split(".")[0]
        if major.isdigit() and int(major) >= 8:
            return candidate
    return None


def find_mono_cecil(explicit: str | None) -> Path | None:
    if explicit:
        path = Path(explicit).expanduser()
        return path if path.is_file() else None
    roots = [
        REPO,
        Path.home() / "Desktop/atlas-data/tools",
        Path.home() / ".local/share/atlas/tools",
    ]
    for root in roots:
        if root.is_dir():
            found = next(root.rglob("Mono.Cecil.dll"), None)
            if found:
                return found
    return None


def republish_schema_probe(mono_cecil: str | None) -> None:
    sdk = find_dotnet_sdk()
    if sdk is None:
        raise SystemExit(
            "SchemaProbe needs the .NET 8 SDK or newer: "
            "https://dotnet.microsoft.com/download/dotnet/8.0"
        )
    cecil = find_mono_cecil(mono_cecil)
    if cecil is None:
        raise SystemExit(
            "Mono.Cecil.dll not found. Run an import once so Atlas downloads "
            "AssetStudio, or pass --mono-cecil PATH."
        )
    project = REPO / "importer/SchemaProbe/SchemaProbe.csproj"
    published = REPO / "importer/SchemaProbe/published"
    result = subprocess.run(
        [
            sdk,
            "publish",
            str(project),
            "-c",
            "Release",
            "-o",
            str(published),
            "-p:MonoCecilPath=" + str(cecil),
        ]
    )
    if result.returncode != 0:
        raise SystemExit(f"dotnet publish SchemaProbe failed ({result.returncode}).")
    missing = [n for n in SCHEMA_PROBE_REQUIRED if not (published / n).is_file()]
    if missing:
        raise SystemExit("SchemaProbe publish is missing: " + ", ".join(missing))
    write_helper_stamp(published, helper_source_files(project.parent))
    print("SchemaProbe republished to importer/SchemaProbe/published/")


def republish_rasterizers() -> None:
    compiler, env = find_cpp_compiler()
    if not compiler:
        raise SystemExit("No working C++ compiler found. " + compiler_hint())
    suffix = ".exe" if os.name == "nt" else ""
    bin_dir = REPO / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    for name in RASTERIZER_NAMES:
        source = REPO / "tools" / (name + ".cpp")
        helper = bin_dir / (name + suffix)
        staging = helper.with_name(helper.name + ".building-" + str(os.getpid()))
        try:
            result = subprocess.run(
                compiler_command(
                    compiler, source, staging, obj=staging.with_suffix(".obj")
                ),
                env={**os.environ, **env} if env else None,
            )
            if result.returncode != 0 or not staging.is_file():
                raise SystemExit(f"Compiling {name} failed ({result.returncode}).")
            staging.replace(helper)
        finally:
            staging.unlink(missing_ok=True)
            staging.with_suffix(".obj").unlink(missing_ok=True)
        print(f"{name} republished to bin/{helper.name}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mono-cecil", help="Path to Mono.Cecil.dll")
    parser.add_argument("--schema-only", action="store_true")
    parser.add_argument("--rasterizers-only", action="store_true")
    args = parser.parse_args()
    if not args.rasterizers_only:
        republish_schema_probe(args.mono_cecil)
    if not args.schema_only:
        republish_rasterizers()
    print("Done. Imports will use the republished helpers; import never compiles.")


if __name__ == "__main__":
    main()
