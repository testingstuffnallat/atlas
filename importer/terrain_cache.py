"""Validated local terrain results, separate from the active application cache.

Keys include source identity, processor code, selected mesher, quality, and cave
inputs. Files are copied on restore: later imports must never mutate a cache entry
through a shared inode. No source game files are written or packaged.
"""

import hashlib
import json
import os
from pathlib import Path
import shutil
import time
import uuid
from data_sections import clear_directory, ensure_dir, exclusive_lock

def helper_digest(path):
    """Digest a helper binary plus the libraries beside it.

    Hashing only the main DLL/executable missed sibling upgrades
    (AssetStudio/TerrainProbe ship as a folder of DLLs), so cached
    terrain could be restored after the exporter/mesher changed.
    """
    path = Path(path)
    folder = path if path.is_dir() else path.parent
    if not folder.is_dir():
        return digest(path) if path.is_file() else None
    entries = []
    for item in sorted(folder.rglob("*")):
        if (
            item.is_file()
            and not item.is_symlink()
            and (
                item.parent == folder
                or item.relative_to(folder).parts[0] == "runtimes"
            )
            and item.suffix.lower() in {".dll", ".json", ".exe", ".dylib", ".so"}
        ):
            entries.append(
                [item.relative_to(folder).as_posix(), digest(item)]
            )
    if path.is_file() and all(name != path.name for name, _ in entries):
        entries.append([path.name, digest(path)])
    return hashlib.sha256(
        json.dumps(entries, sort_keys=True).encode()
    ).hexdigest()


def digest(path):
    with Path(path).open("rb") as stream:
        value = hashlib.sha256()
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            value.update(block)
        return value.hexdigest()


class TerrainCache:
    def __init__(self, importer, mesh_only, width, metadata=None):
        self.output = importer.build / "data"
        self.root = importer.build / "work/terrain-cache"
        kind = getattr(importer.args, "terrain_source", "mini2")
        # A snapshot path lets terrain overlap the world-catalog branch,
        # which rewrites data/metadata.json; origin/world_size/slot_biomes
        # are identical in the snapshot, so cache keys are unchanged.
        metadata = json.loads(
            (metadata or self.output / "metadata.json").read_text(
                encoding="utf-8-sig"
            )
        )
        inputs = dict(
            game=getattr(getattr(importer, "profile", None), "id", None)
            or getattr(importer, "identity", "subnautica"),
            source=kind,
            mesh_only=mesh_only,
            resolution=None if mesh_only else width,
            mesh_detail=getattr(importer.args, "mesh_detail", 8),
            tiled_mesh=getattr(importer.args, "tiled_mesh", False),
            origin=metadata["origin"],
            world_size=metadata["world_size"],
        )
        tools = importer.build / "tools"
        names = ["build_view_mesh.cpp", "terrain_mesh_io.h", "extract_full_terrain.py"]
        # The importer driver is hashed as the map section's reachable
        # method/tool closure, not whole import_game.py: editing an
        # unrelated stage must not discard cached terrain.  A bare
        # stand-in importer (tests) falls back to the whole file.
        stage_code = getattr(importer, "stage_code_digest", None)
        inputs["driver"] = (
            stage_code("map")
            if callable(stage_code)
            else digest(Path(__file__).with_name("import_game.py"))
        )
        inputs["cache_driver"] = digest(Path(__file__))
        # game_world carries the Below Zero layer and small-cave mapping
        # build_small_caves uses; a mapping fix must invalidate terrain.
        game_world = tools / "game_world.py"
        if game_world.is_file():
            inputs["game_world"] = digest(game_world)
        if getattr(importer.args, "tiled_mesh", False):
            inputs["profile_driver"] = digest(
                Path(__file__).with_name("map_profiles.py")
            )
        if not mesh_only:
            names += [
                "raster_mesh_depth.cpp",
                "raster_cave_intervals.cpp",
                "build_small_caves.cpp",
                "build_small_caves.py",
            ]
            inputs["slot_biomes"] = metadata.get("slot_biomes", {})
            inputs["caves"] = {
                name: digest(self.output / name)
                for name in ("slots.bin", "cave-batches.json")
            }
        inputs["processors"] = {
            name: digest(tools / name) for name in names if (tools / name).is_file()
        }
        native = getattr(importer.args, "rasterizers", None)
        if native:
            suffix = ".exe" if os.name == "nt" else ""
            inputs["native"] = {
                name: digest(native / (name + suffix))
                for name in ["build_view_mesh"]
                + (
                    []
                    if mesh_only
                    else [
                        "raster_mesh_depth",
                        "raster_cave_intervals",
                        "build_small_caves",
                    ]
                )
                if (native / (name + suffix)).is_file()
            }
        if kind == "full":
            here = Path(__file__).resolve().parent
            helper = (
                getattr(importer.args, "terrain_probe", None)
                or here / "TerrainProbe/published/TerrainProbe.dll"
            )
            inputs["mesher"] = helper_digest(helper)
            inputs["game_mesher"] = digest(
                importer.game / "Managed/Assembly-CSharp-firstpass.dll"
            )
            worlds = [
                p / "CompiledOctreesCache"
                for p in (importer.game / "StreamingAssets/SNUnmanagedData").iterdir()
                if (p / "CompiledOctreesCache").is_dir()
            ]
            if len(worlds) != 1:
                raise ValueError("Expected one source terrain world")
            sources = sorted(worlds[0].glob("*.optoctrees"))
            sources += [worlds[0].parent / "index.txt"]
        else:
            sources = [importer.bundle("main-discrete_assets_worldmeshes_")]
        if kind == "mini2":
            inputs["exporter"] = helper_digest(importer.args.assetstudio)
        # Hash contents, not size+mtime: a same-size game update within
        # the filesystem's mtime resolution (coarse on Windows) must not
        # reuse stale terrain.
        inputs["files"] = [
            (p.name, p.stat().st_size, digest(p)) for p in sources
        ]
        self.key = hashlib.sha256(
            json.dumps(inputs, sort_keys=True).encode()
        ).hexdigest()
        self.entry = self.root / self.key
        self.required = ["mesh3d/terrain.bin", "mesh3d/index.json"]
        if not mesh_only:
            import data_sections

            self.required += data_sections.files("terrain", importer.profile)
        self.extras = (
            []
            if mesh_only
            else ["terrain-raster-stats.json", "cave-interval-stats.json"]
        ) + (["full-terrain-report.json"] if kind == "full" else [])

    def _entry_lock(self, blocking=True):
        # Parallel map profiles generate in isolated build trees but
        # share this cache through a linked work directory, and two
        # imports of one game are serial only within one Atlas
        # process. Restore/store of one entry therefore serialise on
        # a per-key OS lock: a restore must never read an entry a
        # concurrent store is replacing, and vice versa. Generation
        # itself stays parallel; only the copy in/out waits.
        return exclusive_lock(self.root / (self.key + ".lock"), blocking=blocking)

    def restore(self):
        with self._entry_lock():
            return self._restore_locked()

    def _restore_locked(self):
        try:
            manifest = json.loads(
                (self.entry / "cache.json").read_text(encoding="utf-8-sig")
            )
            files = manifest["files"]
            if manifest["key"] != self.key or not all(
                name in files for name in self.required
            ):
                return False
            for name, info in files.items():
                relative = Path(name)
                if relative.is_absolute() or ".." in relative.parts:
                    return False
                source = self.entry / relative
                if (
                    source.is_symlink()
                    or not source.is_file()
                    or source.stat().st_size != info["bytes"]
                    or digest(source) != info["sha256"]
                ):
                    return False
            # Restore replaces mesh3d as a whole, after validation: a
            # retained partial mesh may hold detail tiles this entry
            # does not, and copying over them would leave stale tiles
            # beside the restored index (and a later store would cache
            # them as part of this entry).
            clear_directory(self.output / "mesh3d")
            for name in files:
                target = self.output / name
                ensure_dir(target.parent, parents=True, exist_ok=True)
                if target.exists():
                    target.unlink()
                shutil.copy2(self.entry / name, target)
            self.entry.touch()
            return True
        except (OSError, ValueError, KeyError, TypeError):
            return False

    def store(self):
        # Reuse is optional: a cache-copy failure must not discard valid import results.
        try:
            with self._entry_lock():
                self._store()
            return True
        except OSError:
            return False

    def _store(self):
        if not all((self.output / name).is_file() for name in self.required):
            return
        ensure_dir(self.root, parents=True, exist_ok=True)
        temporary = self.root / (self.key + ".ready-" + uuid.uuid4().hex)
        ensure_dir(temporary)
        try:
            files = {}
            for name in list(
                dict.fromkeys(
                    self.required
                    + [n for n in self.extras if (self.output / n).is_file()]
                    + [
                        p.relative_to(self.output).as_posix()
                        for p in (self.output / "mesh3d").rglob("*")
                        if p.is_file()
                    ]
                )
            ):
                source = self.output / name
                target = temporary / name
                ensure_dir(target.parent, parents=True, exist_ok=True)
                shutil.copy2(source, target)
                files[name] = dict(bytes=target.stat().st_size, sha256=digest(target))
            (temporary / "cache.json").write_text(
                json.dumps(dict(key=self.key, created=time.time(), files=files)),
                encoding="utf-8",
            )
            if self.entry.exists():
                shutil.rmtree(self.entry)
            temporary.replace(self.entry)
            # Bound disk use when trying different sources and qualities.
            entries = sorted(
                (
                    p
                    for p in self.root.iterdir()
                    if p.is_dir() and (p / "cache.json").is_file()
                ),
                key=lambda p: p.stat().st_mtime,
                reverse=True,
            )
            for old in entries[4:]:
                # Never prune an entry another import is restoring or
                # storing right now; it stays over the bound until a
                # later store prunes it.
                try:
                    with exclusive_lock(self.root / (old.name + ".lock")):
                        shutil.rmtree(old)
                except RuntimeError:
                    pass
        finally:
            if temporary.exists():
                shutil.rmtree(temporary)
