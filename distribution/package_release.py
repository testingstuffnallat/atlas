#!/usr/bin/env python3
"""Build clean distribution artifacts; game data is never a package input.

Run on the OS/CPU being packaged after compiling the Rust distribution binary.
Native terrain helpers are compiled here. SchemaProbe can be pre-published by
the developer; .NET SDK is never required on an end user's machine.
"""

from __future__ import annotations
import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from bootstrap_tools import CATALOG, Reporter, download, unpack, rid, SetupError

ROOT = Path(__file__).resolve().parents[1]
APP_NAME = "Atlas"
import tomllib

VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8-sig"))[
    "package"
]["version"]
DATA_FILES = {
    "base-planner.json",
    "planning.json",
    "field-guide.json",
    "encyclopedia-details.json",
    "encyclopedia-textures.json",
    "encyclopedia-models.json",
    "encyclopedia-prefab-data.json",
    "world-features.json",
    "recipes.json",
    "events.json",
    "encyclopedia.json",
    "crafting-icons.json",
    "event-audio.json",
    "metadata.json",
    "catalog.json",
    "object-capabilities.json",
    "entity-identifiers.json",
    "tech-info.json",
    "overlay-sites.json",
    "aurora-hazards.json",
    "aurora-shape.json",
    "sea-treader-paths.json",
    "mvb-placement.json",
    "cave-batches.json",
    "vertex-types.bin",
    "material-sampling.json",
    "terrain.bin",
    "objects.bin",
    "slots.bin",
    "biomes.bin",
    "lifepod-start-mask.bin",
    "mvb-placement-mask.bin",
    "cave-intervals.bin",
    "cave-interval-offsets.bin",
    "small-cave-groups.bin",
    "small-cave-surface-groups.bin",
    "small-cave-surface-ceilings.bin",
}
BINARY_SENTINELS = [
    b'"slot_biomes": {',
    b'"candidates": {',
    b'"original_name": "Rudimentary Tablet"',
    b"CellsCache/baked-batch-cells-11-13-14.bin",
]
EXCLUDE_PARTS = {
    "__pycache__",
    ".git",
    "obj",
    "bin",
    "published",
    "outputs",
    "artefacts",
    "work",
    "evidence",
    "data",
    "target",
    ".venv",
    "encyclopedia-textures",
    "encyclopedia-models",
    "encyclopedia-images",
    "crafting-icons",
    "event-audio",
    "mesh3d",
    "terrain-colours",
    "map-imports",
    "map-import-work",
    "aurora-models",
    "base-models",
    "object-models",
    "base-planner-models",
    ".release-tools",
}


def audit_tree(root, executable=None):
    errors = []
    files = []
    for p in Path(root).rglob("*"):
        if not p.is_file():
            continue
        relative = p.relative_to(root)
        files.append(str(relative))
        if any(
            part in relative.parts
            for part in [
                "encyclopedia-textures",
                "encyclopedia-models",
                "encyclopedia-images",
                "crafting-icons",
                "event-audio",
                "terrain-colours",
                "map-imports",
                "map-import-work",
                "aurora-models",
                "base-models",
                "object-models",
                "base-planner-models",
            ]
        ):
            errors.append(str(relative))
        if any(
            part.lower() == "fmodstudio.bundle" for part in relative.parts
        ) or p.name.lower() in [
            "fmodstudio",
            "fmodstudio.dll",
            "fmod.dll",
            "fmodunity.dll",
            "libfmodstudio.so",
            "libfmod.so",
        ]:
            errors.append(str(relative))
        if (
            p.name in {"gameinfo.json", "scene-objects.bin", "global-objects.bin"}
            or "CellsCache" in relative.parts
        ):
            errors.append(str(relative))
        if p.name in DATA_FILES or p.name.startswith("depth-") and p.suffix == ".bin":
            errors.append(str(relative))
        if p.name in [
            "Assembly-CSharp.dll",
            "Assembly-CSharp-firstpass.dll",
            "UnityEngine.dll",
            "UnityEngine.CoreModule.dll",
        ] or p.suffix.lower() in [
            ".bundle",
            ".assets",
            ".obj",
            ".atlasmesh",
            ".optoctrees",
            ".bank",
            ".wav",
            ".ogg",
            ".mp3",
            ".fsb",
        ]:
            errors.append(str(relative))
        if (
            p.suffix.lower() in [".png", ".jpg", ".jpeg"]
            and "runtime" not in relative.parts
        ):
            authored_icon = ROOT / "assets/atlas-icon.png"
            if (
                p.name != "atlas-icon.png"
                or not authored_icon.is_file()
                or p.read_bytes() != authored_icon.read_bytes()
            ):
                errors.append(str(relative))
    if executable:
        content = Path(executable).read_bytes()
        for sentinel in BINARY_SENTINELS:
            if sentinel in content:
                errors.append(
                    "Embedded game dataset marker in executable: " + repr(sentinel)
                )
    if errors:
        raise SetupError(
            "Release audit rejected game-derived content:\n" + "\n".join(errors)
        )
    return {
        "files": len(files),
        "game_data_present": False,
        "binary_embedded_data_scan": bool(executable),
    }


def copy_sources(source, target, native=False):
    for p in source.rglob("*"):
        relative = p.relative_to(source)
        if any(part in EXCLUDE_PARTS for part in relative.parts):
            continue
        if p.name == ".DS_Store":
            continue
        if source.name == "tools" and p.name.startswith("test_"):
            continue
        if source.name == "docs" and (
            relative.parts[0] == "screenshots"
            or p.name in {"index.html", "atlas-icon.png", ".nojekyll"}
        ):
            continue
        if native and (p.name.startswith("test_") or "tests" in relative.parts):
            continue
        if not p.is_file():
            continue
        target.joinpath(relative).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(p, target / relative)


def rust_notices(destination):
    """Ship upstream notices; reject incomplete dependency attribution.

    Cargo archives can omit workspace-root licenses. Audited copies from the
    exact upstream revision live in rust-extra. MPL components also carry their
    complete published source, so availability does not depend on a remote link.
    """
    destination.mkdir(parents=True, exist_ok=True)
    metadata = json.loads(
        subprocess.check_output(
            [
                "cargo",
                "metadata",
                "--manifest-path",
                str(ROOT / "Cargo.toml"),
                "--format-version",
                "1",
                "--offline",
                "--locked",
                "--filter-platform",
                subprocess.check_output(["rustc", "-vV"], text=True)
                .split("host: ")[1]
                .splitlines()[0],
            ],
            text=True,
        )
    )
    records = []
    for package in metadata["packages"]:
        if not package.get("source"):
            continue
        source = Path(package["manifest_path"]).parent
        identifier = package["name"] + "-" + package["version"]
        copied = []
        target_root = destination / identifier
        for file in source.rglob("*"):
            relative = file.relative_to(source)
            if not file.is_file():
                continue
            lower = file.name.lower()
            if not (
                lower.startswith(
                    ("license", "licence", "copying", "notice", "copyright")
                )
                or source.name.startswith("epaint_default_fonts-")
                and file.suffix.lower() == ".txt"
            ):
                continue
            if len(relative.parts) > 3:
                continue
            target = target_root / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(file, target)
            copied.append(str(relative))
        extra = ROOT / "distribution/licenses/rust-extra" / identifier
        if extra.is_dir():
            shutil.copytree(extra, target_root, dirs_exist_ok=True)
            copied.extend(
                str(p.relative_to(extra))
                for p in extra.rglob("*")
                if p.is_file() and p.name != "origin.json"
            )
        if not copied:
            raise SetupError(
                "Missing redistribution notices for "
                + identifier
                + ". Add audited upstream notices under distribution/licenses/rust-extra before packaging."
            )
        source_url = (
            "https://crates.io/api/v1/crates/"
            + package["name"]
            + "/"
            + package["version"]
            + "/download"
        )
        if "MPL-" in (package.get("license") or ""):
            with zipfile.ZipFile(
                target_root / "source.zip", "w", zipfile.ZIP_DEFLATED
            ) as archive:
                for file in source.rglob("*"):
                    if file.is_file() and file.name != ".cargo-ok":
                        archive.write(
                            file, identifier + "/" + str(file.relative_to(source))
                        )
                if extra.is_dir():
                    for file in extra.iterdir():
                        if file.is_file():
                            archive.write(
                                file, identifier + "/upstream-notices/" + file.name
                            )
        records.append(
            {
                "name": package["name"],
                "version": package["version"],
                "license": package.get("license"),
                "repository": package.get("repository"),
                "source_url": source_url,
                "source_included": "MPL-" in (package.get("license") or ""),
                "license_files": sorted(set(copied)),
            }
        )
    (destination / "rust-dependencies.json").write_text(
        json.dumps(records, indent=2) + "\n", encoding="utf-8"
    )
    # Rust's standard library is statically linked too. Retain the toolchain's
    # own copyright inventory and license texts instead of treating it as a crate.
    sysroot = Path(
        subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    )
    documentation = sysroot / "share/doc/rust"
    runtime = destination / "Rust-runtime"
    runtime.mkdir(exist_ok=True)
    for name in ["COPYRIGHT.html", "COPYRIGHT-library.html"]:
        if (documentation / name).is_file():
            shutil.copy2(documentation / name, runtime / name)
    if not (documentation / "licenses").is_dir():
        raise SetupError(
            "Rust runtime license directory is missing; install the rust-docs component."
        )
    shutil.copytree(
        documentation / "licenses", runtime / "licenses", dirs_exist_ok=True
    )
    return len(records)


def compile_rasterizers(target, compiler, platform_id):
    target.mkdir(parents=True, exist_ok=True)
    compiler = (
        compiler
        or shutil.which("clang++")
        or shutil.which("g++")
        or shutil.which("c++")
        or shutil.which("cl")
    )
    if not compiler:
        raise SetupError("A C++17 compiler is required on the release build machine.")
    for name in [
        "raster_mesh_depth",
        "raster_cave_intervals",
        "build_small_caves",
        "build_view_mesh",
    ]:
        output = target / (name + (".exe" if platform_id.startswith("win-") else ""))
        if Path(compiler).stem.lower() == "cl":
            command = [
                compiler,
                "/nologo",
                "/std:c++17",
                "/O2",
                "/EHsc",
                str(ROOT / "tools" / f"{name}.cpp"),
                "/Fe:" + str(output),
            ]
        else:
            command = [
                compiler,
                "-O3",
                "-std=c++17",
                "-pthread",
                str(ROOT / "tools" / f"{name}.cpp"),
                "-o",
                str(output),
            ]
        subprocess.run(command, check=True)


def python_runtime(target, platform_id, cache):
    entry = CATALOG["python"]["runtimes"].get(platform_id)
    if not entry:
        raise SetupError("No pinned Python runtime for " + platform_id)
    archive = download(entry, cache / "downloads", Reporter())
    unpack(archive, target.parent, Reporter())
    if target.name != "python":
        raise SetupError("Python runtime destination must be named python.")
    executable = target / (
        "python.exe" if platform_id.startswith("win-") else "bin/python3"
    )
    if not executable.exists():
        raise SetupError("Pinned Python runtime has an unexpected layout.")


def prepare_schema(source, assetstudio):
    if source and (Path(source) / "SchemaProbe.dll").is_file():
        return Path(source)
    published = ROOT / "importer/SchemaProbe/published"
    if (published / "SchemaProbe.dll").is_file():
        return published
    if not assetstudio:
        raise SetupError(
            "Provide pre-published SchemaProbe with --schema-probe-dir, or an AssetStudio directory/DLL with --assetstudio so the release builder can publish it."
        )
    folder = Path(assetstudio)
    folder = folder.parent if folder.is_file() else folder
    cecil = folder / "Mono.Cecil.dll"
    if not cecil.is_file():
        raise SetupError("Mono.Cecil.dll not found alongside AssetStudio.")
    subprocess.run(
        [
            "dotnet",
            "publish",
            str(ROOT / "importer/SchemaProbe/SchemaProbe.csproj"),
            "-c",
            "Release",
            "-o",
            str(published),
            "-p:MonoCecilPath=" + str(cecil),
        ],
        check=True,
    )
    return published


TERRAIN_HELPER_FILES = (
    "TerrainProbe.dll",
    "TerrainProbe.deps.json",
    "TerrainProbe.runtimeconfig.json",
)


def prepare_terrain(source, game_managed):
    if source:
        published = Path(source)
    else:
        published = ROOT / "importer/TerrainProbe/published"
        if not all((published / name).is_file() for name in TERRAIN_HELPER_FILES):
            if not game_managed:
                raise SetupError(
                    "Provide --terrain-probe-dir with the published TerrainProbe helper, or --game-managed to build it. Game assemblies are compile-time inputs and are never bundled."
                )
            managed = Path(game_managed).expanduser().resolve()
            for name in (
                "Assembly-CSharp-firstpass.dll",
                "UnityEngine.CoreModule.dll",
                "UnityEngine.dll",
            ):
                if not (managed / name).is_file():
                    raise SetupError("Missing terrain build reference: " + name)
            subprocess.run(
                [
                    "dotnet",
                    "publish",
                    str(ROOT / "importer/TerrainProbe/TerrainProbe.csproj"),
                    "-c",
                    "Release",
                    "-o",
                    str(published),
                    "-p:GameManaged=" + str(managed),
                ],
                check=True,
            )
    for name in TERRAIN_HELPER_FILES:
        if not (published / name).is_file():
            raise SetupError("Incomplete TerrainProbe publish output: " + name)
    return published


def copy_terrain_helper(source, target):
    # Strict allowlist: never copy dependencies from the selected game's Managed directory.
    for variant in (None, "below-zero"):
        selected = source if variant is None else source / variant
        if variant is not None and not selected.exists():
            # Below Zero terrain is full-mesh only and needs its own helper
            # variant; shipping without it breaks BZ terrain silently.
            raise SetupError(
                "Missing Below Zero TerrainProbe variant: "
                + str(selected)
                + ". Publish importer/TerrainProbe with "
                "-p:GameProfile=BelowZero into that folder, or supply a "
                "complete --terrain-probe-dir."
            )
        if not all((selected / name).is_file() for name in TERRAIN_HELPER_FILES):
            raise SetupError("Incomplete terrain helper variant: " + str(selected))
        destination = target if variant is None else target / variant
        destination.mkdir(parents=True, exist_ok=True)
        for name in TERRAIN_HELPER_FILES:
            shutil.copy2(selected / name, destination / name)


def archive(root, destination):
    with zipfile.ZipFile(
        destination, "w", zipfile.ZIP_DEFLATED, compresslevel=6, strict_timestamps=False
    ) as z:
        for p in sorted(root.rglob("*")):
            if p.is_file():
                z.write(p, root.name / p.relative_to(root))
    with zipfile.ZipFile(destination) as z:
        if z.testzip() is not None:
            raise SetupError("Archive integrity check failed.")


def build(args):
    platform_id = args.platform or rid()
    output = (
        Path(args.output).expanduser().resolve() if args.output else ROOT / "outputs"
    )
    output.mkdir(parents=True, exist_ok=True)
    binary = (
        Path(args.binary).resolve()
        if args.binary
        else ROOT
        / "target/release"
        / ("atlas.exe" if platform_id.startswith("win-") else "atlas")
    )
    if not binary.is_file():
        raise SetupError("Compile the distribution binary first, or pass --binary.")
    # Reject any executable that embeds a game dataset.
    for marker in BINARY_SENTINELS:
        if marker in binary.read_bytes():
            raise SetupError(
                "The executable still contains a game dataset; refusing to package it."
            )
    schema = prepare_schema(args.schema_probe_dir, args.assetstudio)
    terrain = prepare_terrain(
        getattr(args, "terrain_probe_dir", None), getattr(args, "game_managed", None)
    )
    with tempfile.TemporaryDirectory(
        prefix="atlas-clean-package-", dir=output
    ) as temporary:
        temp = Path(temporary)
        if platform_id.startswith("osx-"):
            package = temp / (APP_NAME + ".app")
            exe = package / "Contents/MacOS/Atlas"
            resources = package / "Contents/Resources/atlas-distribution"
            (package / "Contents").mkdir(parents=True)
            info = {
                "CFBundleExecutable": exe.name,
                "CFBundleIdentifier": "local.abyss.atlas.distribution",
                "CFBundleName": APP_NAME,
                "CFBundleDisplayName": APP_NAME,
                "CFBundleIconFile": "Atlas.icns",
                "CFBundlePackageType": "APPL",
                "CFBundleShortVersionString": VERSION,
                "CFBundleVersion": VERSION,
                "NSHighResolutionCapable": True,
            }
            (package / "Contents/Info.plist").write_bytes(plistlib.dumps(info))
        else:
            package = temp / APP_NAME
            exe = package / (
                APP_NAME + (".exe" if platform_id.startswith("win-") else "")
            )
            resources = package / "resources/atlas-distribution"
        exe.parent.mkdir(parents=True, exist_ok=True)
        resources.mkdir(parents=True, exist_ok=True)
        shutil.copy2(binary, exe)
        if platform_id.startswith("osx-"):
            shutil.copy2(
                ROOT / "assets/Atlas.icns", package / "Contents/Resources/Atlas.icns"
            )
        for folder in ["tools", "importer", "distribution", "assets", "docs"]:
            copy_sources(ROOT / folder, resources / folder, native=True)
        # C# helper is intentionally bundled; game DLLs are never helper inputs here.
        target = resources / "schema-probe"
        target.mkdir()
        # Deliberate allowlist: an accidental DLL beside the publish output
        # must not silently become part of the distributed application.
        for name in [
            "SchemaProbe.dll",
            "SchemaProbe.deps.json",
            "SchemaProbe.runtimeconfig.json",
            "Mono.Cecil.dll",
            "ICSharpCode.Decompiler.dll",
        ]:
            if (schema / name).is_file():
                shutil.copy2(schema / name, target / name)
        for required in [
            "SchemaProbe.dll",
            "Mono.Cecil.dll",
            "ICSharpCode.Decompiler.dll",
            "SchemaProbe.runtimeconfig.json",
        ]:
            if not (target / required).is_file():
                raise SetupError("Incomplete SchemaProbe publish output: " + required)
        copy_terrain_helper(terrain, resources / "terrain-probe")
        compile_rasterizers(resources / "bin", args.cxx, platform_id)
        if not args.no_bundle_python:
            python_runtime(
                resources / "runtime/python", platform_id, output / ".tool-downloads"
            )
        shutil.copy2(ROOT / "distribution/PUBLIC_README.md", resources / "README.md")
        shutil.copy2(ROOT / "LICENSE", resources / "LICENSE")
        notices = resources / "THIRD-PARTY"
        count = rust_notices(notices / "Rust")
        extraction = notices / "Extraction-tools"
        extraction.mkdir(exist_ok=True)
        for license in (ROOT / "distribution/licenses").glob("*.txt"):
            shutil.copy2(license, extraction / license.name)
        if not args.no_bundle_python:
            shutil.copytree(
                ROOT / "distribution/licenses/Python",
                notices / "Python",
                dirs_exist_ok=True,
            )
        shutil.copy2(
            ROOT / "distribution/THIRD_PARTY_NOTICES.md",
            notices / "THIRD_PARTY_NOTICES.md",
        )
        report = audit_tree(package, exe)
        report.update(
            platform=platform_id,
            rust_dependency_notices=count,
            python_bundled=not args.no_bundle_python,
            assetstudio_bundled=False,
            game_files_bundled=False,
            executable_sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
        )
        (output / "release-audit.json").write_text(
            json.dumps(report, indent=2) + "\n", encoding="utf-8"
        )
        final = output / package.name
        if final.exists():
            shutil.rmtree(final)
        shutil.copytree(package, final, symlinks=True)
        archive(final, output / f"Atlas-{platform_id}.zip")
        # Separate source artifact: authored source, rules, and license material only.
        source = temp / "atlas-distribution"
        source.mkdir()
        for name in [
            "Cargo.toml",
            "Cargo.lock",
            "README.md",
            "LICENSE",
            "build.rs",
            ".gitignore",
            ".gitattributes",
        ]:
            shutil.copy2(ROOT / name, source / name)
        for folder in [
            "src",
            "tools",
            "importer",
            "distribution",
            "assets",
            "docs",
            ".github",
        ]:
            copy_sources(ROOT / folder, source / folder, native=False)
        audit_tree(source)
        archive(source, output / "Atlas-source.zip")
    print(
        json.dumps(
            {
                "event": "packaged",
                "directory": str(final),
                "audit": str(output / "release-audit.json"),
            }
        )
    )


# Assemble authored resources and tool runtimes, then audit the result before producing release archives.
def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary")
    p.add_argument("--output")
    p.add_argument("--platform", choices=list(CATALOG["python"]["runtimes"]))
    p.add_argument("--cxx")
    p.add_argument("--schema-probe-dir")
    p.add_argument("--terrain-probe-dir")
    p.add_argument("--game-managed")
    p.add_argument("--assetstudio")
    p.add_argument("--no-bundle-python", action="store_true")
    args = p.parse_args()
    try:
        build(args)
    except (SetupError, OSError, subprocess.CalledProcessError) as error:
        print(str(error), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
