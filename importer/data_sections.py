"""Authored dataset ownership and metadata links for independent cache updates."""

import json
import sys
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from game_profile import GameProfile, profile_for_id

# This catalog mirrors distribution/data-sections.json, which the Rust manager embeds.
# Keep keys, groups, prerequisites, and owned files aligned across both consumers.
CATALOG = json.loads(
    (Path(__file__).resolve().parents[1] / "distribution/data-sections.json").read_text(
        encoding="utf-8-sig"
    )
)
GROUPS = {
    "map": "Map",
    "crafting": "Crafting",
    "encyclopedia": "Encyclopedia",
    "events": "Events",
    "base planning": "Base Planning",
    # The Planning group's entire-section key is "tools" (its tab
    # name): "planning" already names one part in the group, so
    # using it for the group imported only that part and left a
    # failed sibling part (field-guide/fragment-models) marked
    # Failed Import after a 100% Tools reimport.
    "tools": "Planning",
}


def _profile(game):
    # Callers must name the game (profile or id); there is no default,
    # so a forgotten identity cannot silently mean Subnautica.
    return game if isinstance(game, GameProfile) else profile_for_id(game)


UNFINISHED = {"aurora-models", "base-models", "object-models", "fragment-models"}


# Use the authored ownership catalog as the single source of truth for import and deletion boundaries.
def selected(key, game):
    profile = _profile(game)
    available = [
        part
        for part in CATALOG
        if profile.id in part.get("games", ["subnautica", "below-zero"])
    ]
    if key == "all":
        return available
    if key == "unfinished":
        return [p for p in available if p["key"] in UNFINISHED]
    if key in GROUPS:
        # Ordinary Map/Tools groups exclude unfinished models;
        # those import/delete together only through "unfinished".
        return [
            p
            for p in available
            if p["group"] == GROUPS[key] and p["key"] not in UNFINISHED
        ]
    parts = [p for p in available if p["key"] == key]
    if not parts:
        raise ValueError("Dataset is unavailable for " + profile.id + ": " + key)
    return parts


def files(key, game):
    return [name for part in selected(key, game) for name in part["files"]]


def same_file(source, destination):
    """True when both paths name one inode (hardlink finalisation shares
    files between the build tree and the published dataset)."""
    import os

    try:
        return os.path.samefile(source, destination)
    except OSError:
        return False


def copy_file(source, destination):
    """Copy a file, skipping the copy when source and destination are the
    same inode. Seeding build/data from the published dataset after a
    hardlinked publication would otherwise raise SameFileError (and a
    truncating copy would destroy the shared file)."""
    import shutil

    if same_file(source, destination):
        return destination
    return shutil.copy2(source, destination)


def read(root, name, default=None):
    file = root / name
    return (
        json.loads(file.read_text(encoding="utf-8-sig")) if file.is_file() else default
    )


def icon_index(root):
    index = read(root, "crafting-icons.json")
    if index is not None:
        return index
    return {
        i["tech_type"]: i["icon"]
        for i in read(root, "recipes.json", [])
        if i.get("icon")
    }


def apply_icons(items, index, root):
    for item in items:
        value = index.get(item.get("tech_type"))
        item.pop("icon", None)
        if value and (root / value).is_file():
            item["icon"] = value
    return items


def audio_index(doc):
    return dict(
        tracks={
            e["id"]: {k: e[k] for k in ["audio", "unavailable_audio"] if k in e}
            for e in doc["events"]
        },
        extra_events=[
            {k: v for k, v in e.items() if k not in ["audio", "unavailable_audio"]}
            for e in doc["events"]
            if e["id"].startswith(("runtime:", "music:", "bank-audio:"))
            or " @" in e.get("source", "")
        ],
        media_version=doc.get("media_version", 0),
    )


# Reconnect optional media to event records without requiring the event text to be extracted again.
def apply_audio(doc, index, root):
    ids = {e["id"] for e in doc["events"]}
    for extra in index.get("extra_events", []):
        if extra["id"] not in ids:
            doc["events"].append(extra.copy())
            ids.add(extra["id"])
    for event in doc["events"]:
        value = index.get("tracks", {}).get(event["id"], {})
        event["audio"] = [
            t for t in value.get("audio", []) if (root / t["path"]).is_file()
        ]
        event["unavailable_audio"] = value.get("unavailable_audio", [])
    doc["media_version"] = (
        index.get("media_version", 0) if (root / "event-audio").is_dir() else 0
    )
    return doc


def _walk_files(root, exclude_top=()):
    """One scandir pass: ``(dirs, [(relative posix path, size), ...])``.

    Symlinked directories are followed (matching the previous copytree
    clone); callers that must not follow links use ``remove_tree``.
    ``exclude_top`` prunes named top-level entries without descending
    into them, so the immutable map-imports profiles are never walked
    by an addon publish.
    """
    import os

    root = Path(root)
    dirs = []
    files = []
    stack = [(root, "")]
    while stack:
        current, prefix = stack.pop()
        with os.scandir(current) as entries:
            for entry in entries:
                if not prefix and entry.name in exclude_top:
                    continue
                relative = prefix + entry.name
                if entry.is_dir():
                    dirs.append(relative)
                    stack.append((Path(entry.path), relative + "/"))
                elif entry.is_file():
                    files.append((relative, entry.stat().st_size))
                else:
                    raise ValueError("Unsupported dataset entry: " + relative)
    dirs.sort()
    files.sort()
    return dirs, files


def _link_or_copy(source, destination, size):
    """Hardlink, falling back to a hashed copy. Returns (linked, hash|None)."""
    import hashlib, os, shutil

    if same_file(source, destination):
        return True, None
    try:
        os.link(source, destination)
        return True, None
    except OSError:
        pass
    digest = hashlib.sha256()
    with open(source, "rb") as reader, open(destination, "wb") as writer:
        while block := reader.read(1024 * 1024):
            writer.write(block)
            digest.update(block)
    shutil.copystat(source, destination)
    return False, {"bytes": size, "sha256": digest.hexdigest()}


def _parallel(items, work, progress=None, workers=None):
    """Run ``work(item)`` in a thread pool, reporting from this thread.

    Results keep input order. A progress callback raising (cancellation)
    cancels queued work and propagates; already-running filesystem
    operations finish, which is safe because staging trees are only
    activated after every step succeeds.
    """
    import concurrent.futures, os

    items = list(items)
    if not items:
        return []
    workers = workers or min(8, max(2, os.cpu_count() or 2))
    # Global budget across concurrent game lanes (runner-set).
    budget = os.environ.get("ATLAS_IMPORT_CPU_BUDGET", "")
    if budget.isdigit() and int(budget) > 0:
        workers = max(1, min(workers, int(budget)))
    if len(items) == 1 or workers == 1:
        results = []
        for index, item in enumerate(items, 1):
            results.append(work(item))
            if progress:
                progress(index, item)
        return results
    results = [None] * len(items)
    try:
        pool = concurrent.futures.ThreadPoolExecutor(max_workers=workers)
        futures = {pool.submit(work, item): index for index, item in enumerate(items)}
    except RuntimeError:
        try:
            pool.shutdown(wait=False, cancel_futures=True)
        except Exception:
            pass
        # Deferred cleanup runs on a daemon thread that can outlive the
        # interpreter; submitting then raises "cannot schedule new
        # futures after interpreter shutdown".  Finish serially instead
        # of failing the cleanup (leftovers are swept next import).
        for index, item in enumerate(items, 1):
            results[index - 1] = work(item)
            if progress:
                progress(index, item)
        return results
    with pool:
        done = 0
        try:
            for future in concurrent.futures.as_completed(futures):
                results[futures[future]] = future.result()
                done += 1
                if progress:
                    progress(done, items[futures[future]])
        except BaseException:
            for future in futures:
                future.cancel()
            raise
    return results


PRESERVED_TOP = ("map-imports", "mesh-depth", "map-artifacts")


def clone_unchanged(source, destination, progress=None, exclude=PRESERVED_TOP, stats=None):
    """Link immutable datasets into staging; replacements must unlink before writing.

    The manifest is copied because the staging manifest is edited in
    place. ``map-imports`` profiles are excluded by default: they are
    immutable, are never hashed into the manifest, and activation
    renames the directory into the ready tree instead of cloning
    thousands of profile tiles on every addon publish. Returns
    ``{relative path: size}`` for every cloned file so checksum
    finalisation can reuse the previous manifest for retained files
    without walking them again. Hardlink failures (cross-volume)
    fall back to copies and are counted in ``stats`` when given.
    """
    import time

    source, destination = Path(source), Path(destination)
    dirs, files = _walk_files(source, exclude_top=set(exclude))
    ensure_dir(destination, parents=True, exist_ok=True)
    for relative in dirs:
        ensure_dir(destination / relative, parents=True, exist_ok=True)
    last = 0.0

    def report(count, item):
        nonlocal last
        if progress and time.monotonic() - last >= 0.5:
            progress(count, Path(item[0]).name)
            last = time.monotonic()

    def link(item):
        relative, size = item
        if relative == "manifest.json":
            copy_file(source / relative, destination / relative)
            return relative, size, False
        linked, _ = _link_or_copy(source / relative, destination / relative, size)
        return relative, size, linked

    results = _parallel(files, link, progress=report)
    if stats is not None:
        copied = [size for _, size, linked in results if not linked]
        stats.update(
            cloned_files=len(results),
            cloned_linked=len(results) - len(copied),
            cloned_copied=len(copied),
            cloned_copied_bytes=sum(copied),
        )
    return {relative: size for relative, size, _ in results}


def _owned_match(relative, names):
    return any(relative == name or relative.startswith(name + "/") for name in names)


def retained_hashes(cloned, previous, owned, removed=()):
    """Split cloned files into reusable manifest entries and unknowns.

    A retained file is a hardlink to (or byte copy of) the previously
    published file, so its previous manifest entry stays exact when
    the recorded size matches the cloned size. Files the publish is
    about to overwrite (``owned``) or delete (``removed``), the
    manifest itself and map-imports are never retained. Cloned files
    with no usable previous entry are returned as ``missing`` so the
    caller hashes exactly those instead of walking the whole tree;
    nothing is silently dropped from the new manifest.
    """
    previous = previous or {}
    owned = [str(name).strip("/") for name in owned]
    removed = [str(name).strip("/") for name in removed]
    retained = {}
    missing = []
    for relative, size in sorted(cloned.items()):
        if (
            relative == "manifest.json"
            or relative in PRESERVED_TOP
            or relative.startswith(tuple(name + "/" for name in PRESERVED_TOP))
            or _owned_match(relative, owned)
            or _owned_match(relative, removed)
        ):
            continue
        entry = previous.get(relative)
        if (
            isinstance(entry, dict)
            and entry.get("bytes") == size
            and entry.get("sha256")
        ):
            retained[relative] = entry
        else:
            missing.append(relative)
    return retained, missing


def staged_hashes(ready, source, previous, progress=None, known=None, retained=None, owned=None):
    """Stream checksums; reuse unchanged inodes and report bytes checked.

    ``known`` carries hashes computed while copying (keyed by
    ready-relative path). With ``owned`` given, only those ready
    entries are walked and hashed and ``retained`` manifest entries
    (from ``retained_hashes``) are carried over untouched: an addon
    publish no longer stats the whole retained dataset. Without
    ``owned`` the whole ready tree is walked, pruning map-imports
    instead of descending into it. Hashing is parallel and results
    are assembled in sorted path order.
    """
    import hashlib, time

    ready, source = Path(ready), Path(source)
    known = known or {}
    previous = previous or {}
    if owned is not None:
        seen = {}
        for name in owned:
            name = str(name).strip("/")
            if not name or name == "manifest.json" or name in PRESERVED_TOP or name.startswith(tuple(n + "/" for n in PRESERVED_TOP)):
                continue
            target = ready / name
            if target.is_dir():
                _, files = _walk_files(target)
                for relative, size in files:
                    seen[name + "/" + relative] = size
            elif target.is_file():
                seen[name] = target.stat().st_size
            else:
                raise ValueError("Import did not generate " + name)
        paths = sorted(seen.items())
    else:
        _, paths = _walk_files(ready, exclude_top=set(PRESERVED_TOP))
        paths = [(name, size) for name, size in paths if name != "manifest.json"]
    result = dict(retained or {})
    total = sum(size for _, size in paths)
    done = 0
    last = 0.0

    def report(name, force=False):
        nonlocal last
        if progress and (force or time.monotonic() - last >= 0.5):
            progress(done / max(1, total), name)
            last = time.monotonic()

    def hash_file(item):
        name, size = item
        digest = hashlib.sha256()
        with (ready / name).open("rb") as stream:
            while block := stream.read(1024 * 1024):
                digest.update(block)
        return name, {"bytes": size, "sha256": digest.hexdigest()}

    pending = []
    for name, size in paths:
        if name in result:
            done += size
            continue
        entry = previous.get(name)
        old = source / name
        same = False
        if entry and entry.get("bytes") == size and old.is_file():
            ready_stat = (ready / name).stat()
            old_stat = old.stat()
            same = (old_stat.st_ino, old_stat.st_dev) == (
                ready_stat.st_ino,
                ready_stat.st_dev,
            )
        if name in known and known[name].get("bytes") == size:
            result[name] = known[name]
            done += size
        elif same:
            result[name] = entry
            done += size
        else:
            pending.append((name, size))
        report(name)

    def hashed(count, item):
        nonlocal done
        done += item[1]
        report(item[0])

    for name, entry in _parallel(pending, hash_file, progress=hashed):
        result[name] = entry
    if progress:
        progress(1.0, "Checksums complete")
    return {name: result[name] for name in sorted(result)}


def copy_progress(source, target, progress, stats=None):
    """Stage a dataset, hardlinking where possible, in parallel.

    Files that cannot be linked (cross-device) are copied and hashed
    during the copy. Returns {target-relative path: {"bytes",
    "sha256"}} for copied files so finalisation does not read them
    again. Linked files share an inode with the build tree; callers
    that later rewrite staged data must unlink before writing (see
    Importer.cached_stage). Link/copy fallbacks are counted in
    ``stats`` when given.
    """
    import time

    source, target = Path(source), Path(target)
    if source.is_dir():
        dirs, files = _walk_files(source)
        ensure_dir(target, parents=True, exist_ok=True)
        for relative in dirs:
            ensure_dir(target / relative, parents=True, exist_ok=True)
        items = [(relative, size, source / relative, target / relative) for relative, size in files]
    else:
        ensure_dir(target.parent, parents=True, exist_ok=True)
        items = [(target.name, source.stat().st_size, source, target)]
    total = sum(size for _, size, _, _ in items)
    done = 0
    last = 0.0

    def report(count, item):
        nonlocal done, last
        done += item[1]
        if time.monotonic() - last >= 0.5:
            progress(done / max(1, total), Path(item[0]).name)
            last = time.monotonic()

    def stage(item):
        relative, size, src, dst = item
        linked, entry = _link_or_copy(src, dst, size)
        return relative, size, linked, entry

    results = _parallel(items, stage, progress=report)
    hashes = {relative: entry for relative, _, _, entry in results if entry}
    if stats is not None:
        copied = [size for _, size, linked, _ in results if not linked]
        stats["linked"] = stats.get("linked", 0) + len(results) - len(copied)
        stats["copied"] = stats.get("copied", 0) + len(copied)
        stats["copied_bytes"] = stats.get("copied_bytes", 0) + sum(copied)
    progress(1.0, source.name)
    return hashes


def stage_owned(ready, jobs, progress=None, stats=None):
    """Stage every job's owned entries into ``ready`` exactly once.

    ``jobs`` are dicts with ``key``, ``source`` (a build data
    directory) and ``owned`` (entry names). All sources are checked
    before anything is staged, so a missing output fails the whole
    batch explicitly instead of publishing a partial group. Later
    jobs overwrite earlier ones for a duplicate owned entry, in the
    order given; overwritten entries are reported in ``stats``.
    Returns hashes for copied files, keyed by ready-relative path.
    """
    ready = Path(ready)
    missing = []
    for job in jobs:
        for name in job["owned"]:
            if not (Path(job["source"]) / name).exists():
                missing.append(job["key"] + ": " + name)
    if missing:
        raise ValueError("Import did not generate " + ", ".join(missing))
    known = {}
    staged = {}
    total = sum(len(job["owned"]) for job in jobs)
    position = 0
    for job in jobs:
        for name in job["owned"]:
            if name in staged and stats is not None:
                stats.setdefault("overwritten", []).append(
                    staged[name] + " -> " + job["key"] + ": " + name
                )
            staged[name] = job["key"]
            target = ready / name
            if target.is_dir() and not is_link_dir(target):
                remove_tree(target)
            elif target.exists() or target.is_symlink():
                target.unlink()

            def copied(fraction, detail, name=name, position=position):
                if progress:
                    progress((position + fraction) / max(1, total), name + ", " + detail)

            hashes = copy_progress(
                Path(job["source"]) / name, target, copied, stats=stats
            )
            for relative, entry in hashes.items():
                known[name if relative == name else name + "/" + relative] = entry
            position += 1
    if progress:
        progress(1.0, "Owned data staged")
    return known


def is_link_dir(path):
    """True for a symlink or Windows junction naming a directory.

    Junctions report as ordinary directories to most path APIs, and
    recursive deletion through one would delete the target's files,
    so every tree removal checks this first.
    """
    import os

    path = Path(path)
    if path.is_symlink():
        return True
    isjunction = getattr(os.path, "isjunction", None)
    if isjunction is not None:
        try:
            return bool(isjunction(path))
        except OSError:
            return False
    try:
        attributes = path.lstat().st_file_attributes
    except (OSError, AttributeError):
        return False
    # FILE_ATTRIBUTE_REPARSE_POINT; only junctions/symlinks carry it here.
    return bool(attributes & 0x400)


def _load_fs_utils():
    """The one ensure_dir/resolve_path implementation (tools/fs_utils.py).

    Importer and tools are sibling folders in both source and packaged
    layouts, so load it by path instead of keeping a second copy that
    must be kept in sync by hand.
    """
    import importlib.util

    path = Path(__file__).resolve().parents[1] / "tools/fs_utils.py"
    spec = importlib.util.spec_from_file_location("atlas_fs_utils", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


_fs_utils = _load_fs_utils()
resolve_path = _fs_utils.resolve_path
ensure_dir = _fs_utils.ensure_dir
clear_directory = _fs_utils.clear_directory
acquire_exclusive_lock = _fs_utils.acquire_exclusive_lock
exclusive_lock = _fs_utils.exclusive_lock


def link_dir(source, destination, runner=None, platform=None):
    """Link ``destination`` to the directory ``source``.

    Tries a symlink first; on Windows, where unprivileged symlinks
    usually fail, falls back to a junction (``mklink /J`` needs no
    privilege). Returns "symlink" or "junction". Raises OSError when
    neither works so the caller can log and fall back explicitly.
    ``runner``/``platform`` are injectable for tests.
    """
    import os, subprocess

    source, destination = Path(source), Path(destination)
    try:
        destination.symlink_to(source, target_is_directory=True)
        return "symlink"
    except OSError:
        if (platform or os.name) != "nt":
            raise
    command = ["cmd", "/c", "mklink", "/J", str(destination), str(source)]
    if runner is not None:
        runner(command)
    else:
        subprocess.run(command, check=True, capture_output=True, text=True)
    if not destination.is_dir():
        raise OSError("Junction was not created: " + str(destination))
    return "junction"


def remove_tree(path, ignore_errors=False, stats=None):
    """Delete a file/tree without ever following symlinks or junctions.

    Files unlink in parallel (the Windows teardown tail was tens of
    thousands of serial unlinks); directories are removed bottom-up.
    A symlink/junction itself is unlinked, never recursed into.
    Returns the number of files removed.
    """
    import os, stat

    path = Path(path)
    errors = []

    def record(error):
        if ignore_errors:
            errors.append(error)
        else:
            raise error

    try:
        linked = path.is_symlink() or is_link_dir(path)
    except OSError as error:
        record(error)
        return 0
    if linked:
        try:
            if path.is_symlink():
                path.unlink()
            else:
                os.rmdir(path)
        except OSError as error:
            record(error)
            return 0
        return 1
    try:
        if not path.exists():
            return 0
        if path.is_file():
            path.unlink()
            return 1
    except OSError as error:
        record(error)
        return 0
    files = []
    dirs = []
    stack = [path]
    while stack:
        current = stack.pop()
        dirs.append(current)
        try:
            entries = os.scandir(current)
            with entries:
                for entry in entries:
                    child = Path(entry.path)
                    try:
                        if entry.is_symlink() or is_link_dir(child):
                            files.append(child)
                        elif entry.is_dir(follow_symlinks=False):
                            stack.append(child)
                        else:
                            files.append(child)
                    except OSError as error:
                        # Concurrent deferred cleanup can remove an
                        # entry between scandir and classification.
                        if ignore_errors:
                            errors.append(error)
                        else:
                            raise
        except FileNotFoundError:
            continue  # concurrent deferred cleanup already removed it
        except OSError as error:
            if ignore_errors:
                errors.append(error)
                continue
            raise

    def unlink(child):
        try:
            if child.is_symlink():
                child.unlink()
            elif is_link_dir(child):
                os.rmdir(child)
            else:
                child.unlink()
        except PermissionError:
            # Windows read-only files refuse unlink; clear and retry once.
            try:
                os.chmod(child, stat.S_IWRITE)
                child.unlink()
            except OSError as error:
                errors.append(error)
        except OSError as error:
            errors.append(error)
        return child

    _parallel(files, unlink)
    for folder in sorted(dirs, key=lambda p: len(p.parts), reverse=True):
        try:
            folder.rmdir()
        except OSError as error:
            errors.append(error)
    if stats is not None:
        stats["removed_files"] = stats.get("removed_files", 0) + len(files)
    if errors and not ignore_errors:
        raise errors[0]
    return len(files)


_deferred_lock = threading.Lock()
_deferred_active = set()


def _deferred_key(path):
    # Absolute, normalised identity for overlap checks. Windows paths
    # are case-insensitive, so fold case there; POSIX paths are not.
    import os

    key = os.path.normcase(os.path.abspath(path))
    return key


def _deferred_overlaps(path):
    """Active deferred-deletion paths overlapping ``path``.

    Activation now places the previous dataset inside the import
    scratch folder, and cleanup immediately prunes that same folder.
    Without coordination, cleanup could rename or delete the trash
    tree while its background deletion thread was already removing
    it. That is mostly harmless on POSIX, but Windows refuses to
    rename or remove trees with open or deleting entries, so the
    same tree must only ever have one deleter.
    """
    key = _deferred_key(path)
    with _deferred_lock:
        return {
            active
            for active in _deferred_active
            if key == active
            or key.startswith(active.rstrip("\\/") + "\\")
            or key.startswith(active.rstrip("\\/") + "/")
            or active.startswith(key.rstrip("\\/") + "\\")
            or active.startswith(key.rstrip("\\/") + "/")
        }


def defer_remove(path, logger=None, background=True, trash_root=None):
    """Rename ``path`` aside and delete it off the critical path.

    The rename makes the namespace clean immediately; deletion runs
    in a daemon thread and anything left behind (process exit,
    locked files) is swept by the next import via ``sweep_deferred``.
    Returns the trash path, or None when there was nothing to remove.
    """
    import time, uuid

    path = Path(path)
    if not path.exists() and not path.is_symlink():
        return None
    if background and _deferred_overlaps(path):
        # Another thread already owns deletion of this tree, or of a
        # tree inside it. Renaming an ancestor would invalidate that
        # thread's path, and deleting in parallel races on Windows.
        return path
    if trash_root is not None:
        trash_root = Path(trash_root)
        ensure_dir(trash_root, parents=True, exist_ok=True)
        trash = trash_root / (path.name + "-" + uuid.uuid4().hex[:8])
    else:
        trash = path.parent / (".atlas-trash-" + path.name + "-" + uuid.uuid4().hex[:8])
    def log(message):
        # Cleanup is best-effort and must never mask the import result.
        # In particular the logger writes progress JSON to stdout; a
        # daemon cleanup thread can outlive the importer and hit a
        # closed pipe after the real outcome has been reported.
        if logger is None:
            return
        try:
            logger(message)
        except Exception:
            pass

    if background:
        with _deferred_lock:
            _deferred_active.add(_deferred_key(trash))
    try:
        path.replace(trash)
    except OSError as error:
        log(
            f"Deferred removal rename failed for {path.name} ({error}); "
            "deleting in place"
        )
        if background:
            with _deferred_lock:
                _deferred_active.discard(_deferred_key(trash))
                _deferred_active.add(_deferred_key(path))
        trash = path
    if not background:
        try:
            remove_tree(trash, ignore_errors=True)
        except Exception as error:
            log(f"Deferred cleanup failed for {trash.name} ({error})")
        return trash

    def delete():
        started = time.monotonic()
        try:
            count = remove_tree(trash, ignore_errors=True)
        except Exception as error:
            log(f"Deferred cleanup failed for {trash.name} ({error})")
            return
        finally:
            with _deferred_lock:
                _deferred_active.discard(_deferred_key(trash))
        log(
            f"Deferred cleanup removed {count:,} file(s) from {trash.name} "
            f"in {time.monotonic() - started:.1f}s"
        )

    try:
        threading.Thread(
            target=delete, name="atlas-deferred-cleanup", daemon=True
        ).start()
    except Exception:
        with _deferred_lock:
            _deferred_active.discard(_deferred_key(trash))
        raise
    return trash


def sweep_deferred(parent, logger=None, background=True):
    """Delete trash left by earlier imports below ``parent``.

    Covers deferred-removal renames, the shared trash root and
    previous-dataset backups whose background deletion did not finish
    before the importer exited. A fixed ``.previous`` backup is only
    swept when a live output tree exists beside it; otherwise it may
    be the only copy of the dataset after a crashed activation and
    ``activate_tree`` restores it instead.
    """
    import re

    parent = Path(parent)
    if not parent.is_dir():
        return []
    found = []
    for entry in sorted(parent.iterdir()):
        name = entry.name
        if name.startswith(".atlas-trash-") or name == ".atlas-trash":
            found.append(entry)
        elif re.search(r"\.previous-[0-9a-f]{8}$", name):
            found.append(entry)
        elif name.endswith(".previous") and (parent / name[: -len(".previous")]).exists():
            found.append(entry)
    queued = []
    for entry in found:
        if background and _deferred_overlaps(entry):
            continue
        if logger:
            logger("Sweeping deferred cleanup from an earlier import: " + entry.name)
        defer_remove(entry, logger=logger, background=background)
        queued.append(entry)
    return queued


def activate_tree(ready, output, logger=None, defer=True, backup_root=None):
    """Swap a validated ready tree into place, all-or-nothing.

    Immutable map-imports profiles are renamed from the current
    dataset into the ready tree (never cloned); if the swap fails,
    the previous dataset and its profiles are restored before the
    error propagates. The replaced dataset is renamed aside and
    deleted in the background instead of serially unlinking tens of
    thousands of files on the publish path. Returns a stats dict.
    """
    import uuid

    ready, output = Path(ready), Path(output)
    # Backups normally sit beside the output; a caller that must keep
    # every file inside one root passes backup_root inside that root.
    backup_dir = Path(backup_root) if backup_root is not None else output.parent
    if backup_root is not None:
        ensure_dir(backup_dir, parents=True, exist_ok=True)
    fixed_backup = backup_dir / (output.name + ".previous")
    if not output.exists() and fixed_backup.exists():
        # A crashed activation left the dataset in the backup slot.
        fixed_backup.replace(output)
        if logger:
            logger("Restored dataset from interrupted activation backup")
    elif fixed_backup.exists():
        defer_remove(
            fixed_backup,
            logger=logger,
            background=defer,
            trash_root=backup_dir / ".atlas-trash" if backup_root is not None else None,
        )
    # Saved map profiles and the legacy mesh-depth sidecar are
    # derived data outside section ownership: rename them into the
    # ready tree instead of cloning or hashing them. A sidecar made
    # stale by a terrain/mesh replacement is detected by its
    # signatures at load, never silently shaded.
    moved_profiles = False
    moved_preserved = []
    for name in PRESERVED_TOP:
        preserved = output / name
        if preserved.is_dir() and not is_link_dir(preserved):
            if (ready / name).exists():
                raise ValueError(
                    f"Ready dataset already contains {name}; refusing to "
                    "discard the saved derived data"
                )
            preserved.replace(ready / name)
            moved_preserved.append(name)
            moved_profiles = moved_profiles or name == "map-imports"
    backup = backup_dir / (output.name + ".previous-" + uuid.uuid4().hex[:8])
    had_output = output.exists()
    if had_output:
        output.replace(backup)
    try:
        ready.replace(output)
    except BaseException:
        if had_output and backup.exists():
            backup.replace(output)
        for name in moved_preserved:
            if (ready / name).exists() and output.exists():
                (ready / name).replace(output / name)
        raise
    deferred = None
    if had_output:
        # With a backup root inside scratch, put trash under the
        # retained .atlas-trash root cleanup already preserves,
        # rather than as a loose .atlas-trash-* sibling cleanup
        # would prune while deletion is running.
        deferred = defer_remove(
            backup,
            logger=logger,
            background=defer,
            trash_root=backup_dir / ".atlas-trash" if backup_root is not None else None,
        )
    return {
        "profiles_moved": moved_profiles,
        "backup": str(backup) if had_output else None,
        "deferred": str(deferred) if deferred else None,
    }


def cleanup_import_work(scratch, build, defer=True, logger=None):
    """Retain reusable caches; discard unrelated exports off-path.

    Pruned trees are renamed into a trash root and deleted in the
    background (parallel unlink), so the final cleanup tail no longer
    serially deletes tens of thousands of dump files before the
    import reports complete. Leftovers are swept next import.
    Capability prefab dumps are retained: the encyclopedia stage
    reuses them through the shared work link on reimport.
    """
    scratch, build = Path(scratch), Path(build)
    work = build / "work"
    data = build / "data"
    keep_work = {
        "encyclopedia-prefabs",
        "encyclopedia-textures",
        "terrain-cache",
        "base-models",
        "object-models",
        "fragment-models",
        "base-planner",
        "asset-export-cache",
        "event-audio-cache",
        "section-cache",
        "terrain-colours-materials",
        "capability-prefabs",
    }
    reusable = any((work / name).exists() for name in keep_work)
    trash_root = scratch / ".atlas-trash"
    if not reusable and not (defer and _deferred_overlaps(scratch)):
        defer_remove(scratch, logger=logger, background=defer)
        return

    def prune(folder, keep):
        if not folder.is_dir() or is_link_dir(folder):
            return
        for path in list(folder.iterdir()):
            if path.name in keep or path.name.startswith(".atlas-trash"):
                continue
            if defer and _deferred_overlaps(path):
                continue
            defer_remove(
                path, logger=logger, background=defer, trash_root=trash_root
            )

    if not reusable:
        # A previous-dataset trash tree inside scratch is still
        # being deleted in the background. Prune everything else and
        # leave the shell plus trash for the next sweep, rather than
        # renaming scratch out from under the deletion thread.
        prune(scratch, set())
        return

    prune(scratch, {"build", "source-fingerprint.json", "import.log", ".atlas-trash"})
    prune(build, {"work", "data"})
    prune(work, keep_work)
    prune(work / "encyclopedia-prefabs", {"parsed-prefabs"})
    prune(work / "encyclopedia-textures", set())
    # Only the prefab statistics survive; stale encyclopedia model
    # previews from the removed feature are cleaned up here.
    prune(data, {"encyclopedia-prefab-data.json"})
