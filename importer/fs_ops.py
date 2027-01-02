"""Filesystem operations for the importer build tree and caches.

Extracted from the legacy section catalogue module: these are the
operations the format-v2 pipeline actually uses (atomic-ish copies,
deferred deletion, scratch cleanup, exclusive locks).
"""

import errno
import json
import re
import shutil
import uuid
import os
import threading
import time
from pathlib import Path


def concise_failure_message(message, label=None):
    """One concise failure line; full detail stays in the log.

    Single implementation for orchestrator and importer (Rust
    src/common.rs mirrors it).
    """
    text = str(message or "")
    if "assembly architecture is not compatible" in text:
        return f"{label or 'Game Schema'} failed: .NET architecture incompatible"
    if "filename, directory name, or volume label syntax is incorrect" in text:
        return f"{label or 'AssetStudio'} export failed: invalid Windows path syntax"
    if "-1073741502" in text or "3221225794" in text or "0xc0000142" in text.lower():
        return f"{label or 'Import'} failed: Windows helper startup failed (DLL initialisation)"
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    line = next(
        (line for line in lines if not line.startswith(("COMMAND ", "Traceback", 'File "'))),
        "",
    )
    line = re.sub(r"\s+See\s+(?:[A-Za-z]:\\|/|\\\\)\S+.*$", "", line)
    line = re.sub(r"(?<![\w/])(?:[A-Za-z]:\\|\\\\[^\s]+\\|/[^\s]+/)[^\s:'\"]+", "<path>", line)
    line = re.sub(r"Also Required data failed to import:.*", "Required data failed to import", line)
    if len(line) > 240:
        line = line[:237].rstrip() + "..."
    return line or f"{label or 'Import'} failed"


def replace_with_retry(source, target):
    """Rename with Windows retry and cross-device copy fallback."""
    source, target = Path(source), Path(target)
    for attempt in range(10):
        try:
            os.replace(source, target)
            return
        except PermissionError:
            if attempt == 9:
                raise
            time.sleep(0.2 * (attempt + 1))
        except OSError as error:
            if error.errno != errno.EXDEV:
                raise
            break
    target.parent.mkdir(parents=True, exist_ok=True)
    temporary = target.with_name(target.name + f".copy-{uuid.uuid4().hex}")
    try:
        if source.is_dir() and not source.is_symlink():
            shutil.copytree(source, temporary, symlinks=True)
            if target.is_dir() and not target.is_symlink():
                shutil.rmtree(target)
            elif target.exists() or target.is_symlink():
                target.unlink()
            os.replace(temporary, target)
            shutil.rmtree(source)
        else:
            shutil.copy2(source, temporary)
            os.replace(temporary, target)
            source.unlink()
    finally:
        if temporary.is_dir() and not temporary.is_symlink():
            shutil.rmtree(temporary, ignore_errors=True)
        elif temporary.exists():
            temporary.unlink(missing_ok=True)


def unlink_with_retry(path, *, attempts=40, delay=0.05):
    """Unlink, retrying transient Windows sharing violations.

    A just-terminated child (or its taskkill helper) can hold the
    file briefly after process.wait() returns, so unlink raises
    PermissionError WinError 32. Retry bounded; a file still locked
    after the budget raises rather than being silently left behind.
    Missing files are already the desired end state.
    """
    path = Path(path)
    for attempt in range(attempts):
        try:
            path.unlink(missing_ok=True)
            return
        except PermissionError:
            if attempt == attempts - 1:
                raise
            time.sleep(delay)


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
normalize_windows_path = _fs_utils.normalize_windows_path
validate_windows_handoff_path = _fs_utils.validate_windows_handoff_path
normalize_command = _fs_utils.normalize_command
normalize_env = _fs_utils.normalize_env
ensure_dir = _fs_utils.ensure_dir
clear_directory = _fs_utils.clear_directory
acquire_exclusive_lock = _fs_utils.acquire_exclusive_lock
exclusive_lock = _fs_utils.exclusive_lock
popen_child = _fs_utils.popen_child
run_child = _fs_utils.run_child
is_transient_child_failure = _fs_utils.is_transient_child_failure
format_child_status = _fs_utils.format_child_status


def link_dir(source, destination, runner=None, platform=None):
    """Link ``destination`` to the directory ``source``.

    Tries a symlink first; on Windows, where unprivileged symlinks
    usually fail, falls back to a junction (``mklink /J`` needs no
    privilege). Returns "symlink" or "junction". Raises OSError when
    neither works so the caller can log and fall back explicitly.
    ``runner``/``platform`` are injectable for tests.
    """
    import os, subprocess

    source, destination = normalize_windows_path(source), normalize_windows_path(destination)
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
        run_child(command, check=True, capture_output=True, text=True, encoding="utf-8", errors="replace", retry_transient=True)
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
        replace_with_retry(path, trash)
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


def cleanup_import_work(scratch, build, defer=True, logger=None):
    """Retain reusable caches; discard unrelated exports off-path.

    Pruned trees are renamed into a trash root and deleted in the
    background (parallel unlink), so the final cleanup tail no longer
    serially deletes tens of thousands of dump files before the
    import reports complete. Leftovers are swept next import.
    Capability prefab dumps are retained: the encyclopedia stage
    reuses them through the shared work link on reimport.
    """
    if scratch is None:
        return
    scratch = Path(scratch)
    build = Path(build) if build is not None else scratch / "build"
    work = build / "work"
    data = build / "data"
    keep_work = {
        "encyclopedia-prefabs",
        "encyclopedia-textures",
        "base-models",
        "object-models",
        "fragment-models",
        "base-planner",
        "asset-export-cache",
        "model-cache",
        "event-audio-cache",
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
    # Legacy per-section model caches are superseded by the shared
    # model-cache; retained section work must not keep them forever.
    for section in ("base-models", "object-models", "fragment-models"):
        for legacy in ("bundles", "textures"):
            path = work / section / legacy
            if path.exists() or path.is_symlink():
                defer_remove(path, logger=logger, background=defer, trash_root=trash_root)
    for legacy in ("bundle-cache", "power-module-cache", "texture-batches"):
        path = work / "base-planner" / legacy
        if path.exists() or path.is_symlink():
            defer_remove(path, logger=logger, background=defer, trash_root=trash_root)
    prune(work / "encyclopedia-prefabs", {"parsed-prefabs"})
    prune(work / "encyclopedia-textures", set())
    # Only the prefab statistics survive; stale encyclopedia model
    # previews from the removed feature are cleaned up here.
    prune(data, {"encyclopedia-prefab-data.json"})
