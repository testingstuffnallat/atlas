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
from bootstrap_tools import (
    CATALOG,
    RASTERIZER_NAMES,
    SCHEMA_PROBE_FILES,
    SCHEMA_PROBE_REQUIRED,
    SUPPORTED_PLATFORMS,
    TERRAIN_HELPER_FILES,
    Reporter,
    compiler_command,
    download,
    helper_source_files,
    helper_stale,
    write_helper_stamp,
    unpack,
    rid,
    SetupError,
)

ROOT = Path(__file__).resolve().parents[1]
APP_NAME = "Atlas"
import tomllib

VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8-sig"))[
    "package"
]["version"]
def _catalog_data_names():
    """Generated dataset names from the one authored catalog.

    The audit used to hand-list these beside distribution/
    data-sections.json; the two lists had already drifted (catalog
    datasets the audit did not reject). Deriving from the catalog means
    a new section is rejected from packages automatically.
    """
    sections = json.loads(
        (ROOT / "distribution/data-sections.json").read_text(encoding="utf-8-sig")
    )
    names = set()
    for section in sections:
        for entry in section.get("files", []) + section.get("requires", []):
            names.add(entry.replace("\\", "/").rsplit("/", 1)[-1].lower())
    return names


# Generated files/dirs that are not catalog-owned datasets (caches,
# intermediates, save-derived files) still must never ship.
EXTRA_DATA_NAMES = {
    "base-planner.json",
    "planning.json",
    "encyclopedia-textures.json",
    "encyclopedia-models.json",
    "gameinfo.json",
    "scene-objects.bin",
    "global-objects.bin",
    "vertex-types.bin",
    "material-sampling.json",
    "terrain.bin",
    "encyclopedia-textures",
    "encyclopedia-models",
    "map-imports",
    "map-import-work",
    "cellscache",
}
DATA_FILES = _catalog_data_names() | EXTRA_DATA_NAMES
BINARY_SENTINELS = [
    b'"slot_biomes": {',
    b'"candidates": {',
    b'"original_name": "Rudimentary Tablet"',
    b"CellsCache/baked-batch-cells-11-13-14.bin",
]
# Authored text legitimately contains sentinel-looking strings (test
# fixtures, this file); datasets hide in binaries, JSON and archives.
_SENTINEL_SKIP_SUFFIXES = {
    ".rs", ".py", ".md", ".toml", ".txt", ".html", ".css", ".js",
    ".cs", ".cpp", ".h", ".lock", ".yml", ".yaml", ".gitignore",
    ".gitattributes", ".rc", ".plist",
}
_GAME_ASSEMBLY_PREFIXES = ("assembly-csharp", "unityengine")
_FORBIDDEN_SUFFIXES = {
    ".bundle", ".assets", ".obj", ".atlasmesh", ".optoctrees",
    ".bank", ".wav", ".ogg", ".mp3", ".fsb",
}
_FMOD_NAMES = {
    "fmodstudio", "fmodstudio.dll", "fmod.dll", "fmodunity.dll",
    "libfmodstudio.so", "libfmod.so", "fmodstudio.bundle",
}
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
    ".release-tools",
} | DATA_FILES


def _sentinel_in_stream(stream):
    overlap = max(len(s) for s in BINARY_SENTINELS) - 1
    tail = b""
    while chunk := stream.read(1024 * 1024):
        block = tail + chunk
        if any(sentinel in block for sentinel in BINARY_SENTINELS):
            return True
        tail = block[-overlap:]
    return False


def _file_has_sentinel(path):
    if path.suffix.lower() in _SENTINEL_SKIP_SUFFIXES:
        return False
    with path.open("rb") as stream:
        if _sentinel_in_stream(stream):
            return True
    if zipfile.is_zipfile(path):
        # MPL source archives and any other bundled zip: scan members,
        # not just the compressed bytes where sentinels are invisible.
        with zipfile.ZipFile(path) as archive:
            for member in archive.infolist():
                if member.is_dir() or Path(
                    member.filename
                ).suffix.lower() in _SENTINEL_SKIP_SUFFIXES:
                    continue
                with archive.open(member) as stream:
                    if _sentinel_in_stream(stream):
                        return True
    return False


def audit_tree(root, executable=None):
    """Reject game-derived content anywhere in a package tree.

    Name checks are case-insensitive (``Metadata.json`` and
    ``depth-x.BIN`` used to pass), dataset names derive from the
    catalog, the image exemption covers only the bundled Python
    runtime (any ``runtime`` path component used to exempt PNGs), and
    every binary/JSON/archive file is sentinel-scanned, not only the
    main executable.
    """
    errors = []
    files = []
    scanned = 0
    for p in sorted(Path(root).rglob("*")):
        if not p.is_file():
            continue
        relative = p.relative_to(root)
        files.append(str(relative))
        parts = [part.lower() for part in relative.parts]
        name = p.name.lower()
        if (
            any(part in DATA_FILES for part in parts)
            or name in _FMOD_NAMES
            or "fmodstudio.bundle" in parts
            or (name.startswith("depth-") and name.endswith(".bin"))
            or p.suffix.lower() in _FORBIDDEN_SUFFIXES
            or (
                name.endswith(".dll")
                and name.startswith(_GAME_ASSEMBLY_PREFIXES)
            )
        ):
            errors.append(str(relative))
            continue
        if p.suffix.lower() in (".png", ".jpg", ".jpeg"):
            in_python_runtime = any(
                parts[i : i + 2] == ["runtime", "python"]
                for i in range(len(parts) - 1)
            )
            authored_icon = ROOT / "assets/atlas-icon.png"
            if not in_python_runtime and (
                name != "atlas-icon.png"
                or not authored_icon.is_file()
                or p.read_bytes() != authored_icon.read_bytes()
            ):
                errors.append(str(relative))
                continue
        if p.suffix.lower() not in _SENTINEL_SKIP_SUFFIXES:
            scanned += 1
            if _file_has_sentinel(p):
                errors.append(
                    "Embedded game dataset marker in " + str(relative)
                )
    if executable and Path(executable).is_file():
        # The executable is inside the tree in build(); keep the
        # explicit check for callers auditing it standalone.
        if not any(
            Path(root, f).resolve() == Path(executable).resolve()
            for f in files
        ) and _file_has_sentinel(Path(executable)):
            errors.append("Embedded game dataset marker in executable")
    if errors:
        raise SetupError(
            "Release audit rejected game-derived content:\n"
            + "\n".join(sorted(set(errors)))
        )
    return {
        "files": len(files),
        "game_data_present": False,
        "binary_embedded_data_scan": scanned > 0,
        "sentinel_scanned_files": scanned,
    }


# Files that only maintainers need. The application package (native=True)
# ships runtime code and user docs; the source ZIP keeps everything.
# Notably distribution/licenses (210 files) duplicates the curated
# THIRD-PARTY notices assembled beside it, and BELOW_ZERO_SUPPORT.md
# carries a maintainer's local paths.
NATIVE_EXCLUDE = {
    "distribution": {
        "licenses",
        "tests",
        "package_release.py",
        "prepare_release_ci.py",
        "lock_python_dependencies.py",
        "republish_terrain_probe.py",
    },
    "docs": {
        "MAINTAINERS.md",
        "ARCHITECTURE.md",
        "BELOW_ZERO_SUPPORT.md",
        "MODEL_RENDERING.md",
        "INVENTORY_TOOL.md",
        "EVENT_REACHABILITY_AUDIT.md",
    },
    "assets": {
        # Embedded in the binary (include_str!/include_bytes!) or copied
        # to their platform location separately.
        "base-plan-benchmark.json",
        "atlas-icon.rgba",
        "Atlas.icns",
        "Atlas.ico",
        "Atlas.rc",
    },
    "tools": {
        "generate_base_plan_benchmark.py",
        "atlas_inventory.py",
        "event_reachability_audit.py",
    },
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
        if native and relative.parts[0] in NATIVE_EXCLUDE.get(source.name, set()):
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
    for name in RASTERIZER_NAMES:
        output = target / (name + (".exe" if platform_id.startswith("win-") else ""))
        # Build beside the final path; a failed/interrupted compile
        # must not leave a partial helper in the package tree.
        staging = output.with_name(output.name + ".building-" + str(os.getpid()))
        try:
            subprocess.run(
                compiler_command(
                    compiler,
                    ROOT / "tools" / f"{name}.cpp",
                    staging,
                    obj=staging.with_suffix(".obj"),
                ),
                check=True,
            )
            staging.replace(output)
        finally:
            staging.unlink(missing_ok=True)
            staging.with_suffix(".obj").unlink(missing_ok=True)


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
    sources = helper_source_files(ROOT / "importer/SchemaProbe")
    if source and (Path(source) / "SchemaProbe.dll").is_file():
        # An explicitly supplied helper must match the source, by
        # stamp when it has one and by mtime otherwise. CI builds it
        # fresh after checkout, so it is newer than the source.
        if helper_stale(
            [Path(source) / "SchemaProbe.dll"], sources, stamp_dir=Path(source)
        ):
            raise SetupError(
                "Supplied SchemaProbe is older than importer/SchemaProbe "
                "source; republish it before packaging."
            )
        return Path(source)
    published = ROOT / "importer/SchemaProbe/published"
    if (published / "SchemaProbe.dll").is_file():
        if helper_stale(
            [published / "SchemaProbe.dll"], sources, stamp_dir=published
        ):
            raise SetupError(
                "importer/SchemaProbe/published/SchemaProbe.dll is older "
                "than its source. Republish SchemaProbe (see "
                "docs/RELEASING.md) or pass --schema-probe-dir."
            )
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


TERRAIN_VARIANTS = (
    # (label, subfolder or None, GameProfile or None, CLI flag for its Managed folder)
    ("Subnautica", None, None, "--game-managed"),
    ("Below Zero", "below-zero", "BelowZero", "--below-zero-managed"),
)
TERRAIN_BUILD_REFERENCES = (
    "Assembly-CSharp-firstpass.dll",
    "UnityEngine.CoreModule.dll",
    "UnityEngine.dll",
)


def _terrain_variant_complete(folder):
    return all((folder / name).is_file() for name in TERRAIN_HELPER_FILES)


def prepare_terrain(
    source,
    game_managed,
    below_zero_managed=None,
    published_dir=None,
    run=subprocess.run,
):
    """Return a folder holding both TerrainProbe variants, building any
    missing variant from the matching game's Managed folder.

    A package always ships the Subnautica helper and the Below Zero helper
    in ``below-zero/``; building only one and failing later in
    ``copy_terrain_helper`` made the documented local packaging flow fail
    from scratch. Missing inputs are reported before anything is built.
    """
    if source:
        published = Path(source)
        if (published / ".atlas-helper-source.json").is_file() and helper_stale(
            [published / name for name in TERRAIN_HELPER_FILES],
            helper_source_files(ROOT / "importer/TerrainProbe"),
            stamp_dir=published,
        ):
            raise SetupError(
                "Supplied TerrainProbe is older than importer/TerrainProbe "
                "source; republish it before packaging."
            )
        for label, subfolder, _profile, _flag in TERRAIN_VARIANTS:
            folder = published if subfolder is None else published / subfolder
            if not _terrain_variant_complete(folder):
                raise SetupError(
                    f"Incomplete {label} TerrainProbe variant in {folder}: "
                    f"expected {', '.join(TERRAIN_HELPER_FILES)}. Supply a "
                    "complete --terrain-probe-dir (Subnautica files plus a "
                    "below-zero/ folder), or omit it and build both variants "
                    "with --game-managed and --below-zero-managed."
                )
        return published
    published = (
        Path(published_dir)
        if published_dir
        else ROOT / "importer/TerrainProbe/published"
    )
    managed_by_variant = {
        None: game_managed,
        "below-zero": below_zero_managed,
    }
    # Preflight every missing variant before building any of them, so a
    # missing Below Zero install is reported up front instead of after a
    # Subnautica build that still cannot package.
    builds = []
    missing = []
    terrain_sources = helper_source_files(ROOT / "importer/TerrainProbe")
    for label, subfolder, profile, flag in TERRAIN_VARIANTS:
        folder = published if subfolder is None else published / subfolder
        if _terrain_variant_complete(folder) and not helper_stale(
            [folder / name for name in TERRAIN_HELPER_FILES],
            terrain_sources,
            stamp_dir=published,
        ):
            continue
        managed = managed_by_variant[subfolder]
        if not managed:
            missing.append(f"{label} ({flag} \"/path/to/{label}/Managed\")")
            continue
        managed = Path(managed).expanduser().resolve()
        for name in TERRAIN_BUILD_REFERENCES:
            if not (managed / name).is_file():
                raise SetupError(
                    f"Missing {label} terrain build reference: {managed / name}"
                )
        builds.append((label, folder, profile, managed))
    if missing:
        raise SetupError(
            "TerrainProbe helper variant(s) missing or older than their "
            "source, and no Managed "
            "folder given to build them: "
            + ", ".join(missing)
            + ". Provide both Managed folders, a complete "
            "--terrain-probe-dir, or run "
            "distribution/republish_terrain_probe.py first. Game assemblies "
            "are compile-time inputs and are never bundled."
        )
    for label, folder, profile, managed in builds:
        folder.mkdir(parents=True, exist_ok=True)
        command = [
            "dotnet",
            "publish",
            str(ROOT / "importer/TerrainProbe/TerrainProbe.csproj"),
            "-c",
            "Release",
            "-o",
            str(folder),
            "-p:GameManaged=" + str(managed),
            # Some SDKs emit symbols despite this; stripped below so the
            # second variant's build is never blocked by the first's .pdb.
            "-p:DebugType=none",
            "-p:DebugSymbols=false",
        ]
        if profile:
            command.append("-p:GameProfile=" + profile)
        run(command, check=True)
        (folder / "TerrainProbe.pdb").unlink(missing_ok=True)
        if not _terrain_variant_complete(folder):
            raise SetupError(
                f"Incomplete {label} TerrainProbe publish output in {folder}"
            )
    if builds:
        write_helper_stamp(published, terrain_sources)
    return published


# The one public repository: source, releases and the shipped README all
# come from here. Screenshots are not copied into packages (the audit
# rejects stray PNGs), so the packaged README points at them in the repo.
REPO_URL = "https://github.com/testingstuffnallat/atlas"
REPO_RAW_URL = "https://raw.githubusercontent.com/testingstuffnallat/atlas/main"


def packaged_readme():
    """Root README.md adjusted for life inside a package/source ZIP.

    Relative links to files that ship beside it (docs/*.md, LICENSE,
    assets/atlas-icon.png, distribution/THIRD_PARTY_NOTICES.md) keep
    working; screenshot paths do not ship, so they become absolute URLs.
    """
    text = (ROOT / "README.md").read_text(encoding="utf-8")
    return text.replace(
        "docs/screenshots/", REPO_RAW_URL + "/docs/screenshots/"
    )


def copy_schema_helper(source, target):
    # Deliberate allowlist: an accidental DLL beside the publish output
    # must not silently become part of the distributed application.
    target.mkdir(parents=True, exist_ok=True)
    for name in SCHEMA_PROBE_FILES:
        if (source / name).is_file():
            shutil.copy2(source / name, target / name)
    for required in SCHEMA_PROBE_REQUIRED:
        if not (target / required).is_file():
            raise SetupError("Incomplete SchemaProbe publish output: " + required)
    # The package also bundles importer/SchemaProbe source, so without
    # a stamp bootstrap stale-checks the shipped helper by mtime
    # against that source. Extraction or copying that inverts mtimes
    # would reject the prebuilt helper and demand a .NET SDK rebuild
    # on an end user's machine. The stamp makes the check
    # content-based; prepare_schema has already verified the helper
    # matches this source before it is stamped.
    write_helper_stamp(target, helper_source_files(ROOT / "importer/SchemaProbe"))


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
    host = rid()
    if platform_id != host:
        # Helpers, the bundled Python/.NET and notices all follow the
        # build machine; labelling that package as another platform
        # would ship a mislabelled, broken download.
        raise SetupError(
            f"Cannot package {platform_id} on a {host} host. "
            "Run packaging on the target OS/CPU."
        )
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
    if _file_has_sentinel(binary):
        raise SetupError(
            "The executable still contains a game dataset; refusing to package it."
        )
    schema = prepare_schema(args.schema_probe_dir, args.assetstudio)
    terrain = prepare_terrain(
        getattr(args, "terrain_probe_dir", None),
        getattr(args, "game_managed", None),
        getattr(args, "below_zero_managed", None),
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
        copy_schema_helper(schema, resources / "schema-probe")
        copy_terrain_helper(terrain, resources / "terrain-probe")
        compile_rasterizers(resources / "bin", args.cxx, platform_id)
        if not args.no_bundle_python:
            python_runtime(
                resources / "runtime/python", platform_id, output / ".tool-downloads"
            )
        (resources / "README.md").write_text(packaged_readme(), encoding="utf-8")
        (resources / "VERSION").write_text(VERSION + "\n", encoding="utf-8")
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
            "LICENSE",
            "build.rs",
            ".gitignore",
            ".gitattributes",
            ".cargo/config.toml",
        ]:
            (source / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / name, source / name)
        # Screenshots are excluded from the source ZIP too, so it gets the
        # same adjusted README as the application package.
        (source / "README.md").write_text(packaged_readme(), encoding="utf-8")
        # The archive name stays Atlas-source.zip for download URLs;
        # the version travels inside it.
        (source / "VERSION").write_text(VERSION + "\n", encoding="utf-8")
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
    p.add_argument("--platform", choices=list(SUPPORTED_PLATFORMS))
    p.add_argument("--cxx")
    p.add_argument("--schema-probe-dir")
    p.add_argument("--terrain-probe-dir")
    p.add_argument(
        "--game-managed",
        help="Subnautica Managed folder, to build the Subnautica TerrainProbe variant",
    )
    p.add_argument(
        "--below-zero-managed",
        help="Below Zero Managed folder, to build the Below Zero TerrainProbe variant",
    )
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
