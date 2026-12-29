#!/usr/bin/env python3
"""Prepare CI tools without sending proprietary game assemblies to a runner.

TerrainProbe is an architecture-independent authored .NET adapter. Its audited
release asset is pinned to both its checksum and the source it was built from.
SchemaProbe is rebuilt on each runner using pinned upstream AssetStudio tooling.
"""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import zipfile

from bootstrap_tools import CATALOG, TERRAIN_PROBE_FILES, Reporter, download, unpack

ROOT = Path(__file__).resolve().parents[1]


def validate_release_tag(version, environ=None):
    release_tag = (os.environ if environ is None else environ).get("RELEASE_TAG")
    if release_tag is not None and release_tag != "v" + version:
        raise RuntimeError("Release tag must match Cargo.toml version v" + version)


def main():
    manifest = json.loads(
        (ROOT / "distribution/build-tools.json").read_text(encoding="utf-8-sig")
    )
    for relative, expected in manifest["source_sha256"].items():
        if hashlib.sha256((ROOT / relative).read_bytes()).hexdigest() != expected:
            raise RuntimeError(
                "Rebuild and publish TerrainProbe after modifying " + relative
            )
    tools = ROOT / ".release-tools"
    tools.mkdir(exist_ok=True)
    subprocess.run(
        [
            "gh",
            "release",
            "download",
            manifest["tag"],
            "--repo",
            manifest["repository"],
            "--pattern",
            manifest["asset"],
            "--dir",
            str(tools),
            "--clobber",
        ],
        check=True,
    )
    archive = tools / manifest["asset"]
    if hashlib.sha256(archive.read_bytes()).hexdigest() != manifest["sha256"]:
        raise RuntimeError("TerrainProbe helper checksum mismatch")
    allowed = TERRAIN_PROBE_FILES
    terrain = tools / "terrain-probe"
    terrain.mkdir(exist_ok=True)
    with zipfile.ZipFile(archive) as z:
        if {n for n in z.namelist() if not n.endswith("/")} != allowed:
            raise RuntimeError("Unexpected file in TerrainProbe helper archive")
    unpack(archive, terrain, Reporter())
    assetstudio = tools / "assetstudio"
    upstream = download(CATALOG["assetstudio"], tools / "downloads", Reporter())
    unpack(upstream, assetstudio, Reporter())
    cecil = list(assetstudio.rglob("Mono.Cecil.dll"))
    if len(cecil) != 1:
        raise RuntimeError("Expected one Mono.Cecil.dll in pinned AssetStudio archive")
    subprocess.run(
        [
            "dotnet",
            "publish",
            str(ROOT / "importer/SchemaProbe/SchemaProbe.csproj"),
            "-c",
            "Release",
            "-o",
            str(tools / "schema-probe"),
            "-p:MonoCecilPath=" + str(cecil[0]),
        ],
        check=True,
    )
    version = __import__("tomllib").loads(
        (ROOT / "Cargo.toml").read_text(encoding="utf-8-sig")
    )["package"]["version"]
    validate_release_tag(version)


if __name__ == "__main__":
    main()
