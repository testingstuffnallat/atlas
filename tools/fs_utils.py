"""Filesystem helpers safe under Windows junction paths.

Isolated addon build trees link shared work caches back to the main
build with symlinks, falling back to Windows junctions when
unprivileged symlinks are unavailable. Creating a directory through
a junction path can raise ``FileExistsError`` (WinError 183) even
with ``exist_ok=True`` and even for names that do not exist, so
directory creation resolves the existing ancestor to its real path
first and creates below that instead.

This is the single implementation: ``importer/fs_ops.py`` loads it
by path (importer and tools are sibling folders in both source and
packaged layouts).
"""

import contextlib
import os
from pathlib import Path
import shutil
import time


def normalize_windows_path(path):
    """Ordinary spelling of a Windows verbatim drive/UNC path.

    Canonical/real paths remain useful internally for containment;
    values handed to display, persistence, environment, plans,
    configs or subprocesses must not carry ``\\\\?\\`` because some
    helpers string-join components and Windows then rejects the
    resulting double separator. Other device paths are unchanged.
    """
    text = str(path).replace("/", "\\")
    if text.startswith("\\\\?\\UNC\\"):
        return Path("\\\\" + text[8:])
    if (
        text.startswith("\\\\?\\")
        and len(text) >= 7
        and text[4].isalpha()
        and text[5] == ":"
        and text[6] == "\\"
    ):
        return Path(text[4:])
    return Path(path)


def validate_windows_handoff_path(path):
    ordinary = normalize_windows_path(path)
    text = str(ordinary)
    windows_absolute = (
        len(text) >= 3 and text[1] == ":" and text[2] in "\\/"
    ) or text.startswith("\\\\")
    if not windows_absolute:
        return ordinary
    if len(text) > 259:
        raise ValueError(
            f"Path is too long for Windows import tools: {ordinary}. "
            "Choose a shorter Atlas folder."
        )
    for component in text.replace("/", "\\").split("\\"):
        if not component:
            continue
        if component.endswith((".", " ")) and not component.endswith(":"):
            raise ValueError(
                "Path contains a folder name Windows import tools cannot "
                f"use safely: {ordinary}. Choose a different Atlas folder."
            )
        stem = component.split(".", 1)[0].upper()
        if stem in {"CON", "PRN", "AUX", "NUL"} or (
            len(stem) == 4
            and stem[:3] in {"COM", "LPT"}
            and stem[3].isdigit()
            and stem[3] != "0"
        ):
            raise ValueError(
                f"Path contains a reserved Windows folder name: {ordinary}. "
                "Choose a different Atlas folder."
            )
    return ordinary


def _normalize_arg(arg):
    if isinstance(arg, (str, os.PathLike)):
        text = str(arg).replace("/", "\\")
        if text.startswith("\\\\?\\"):
            return str(normalize_windows_path(arg))
    return arg


def normalize_command(command):
    return [_normalize_arg(arg) for arg in command]


def normalize_env(env):
    if env is None:
        return None
    return {
        key: _normalize_arg(value)
        for key, value in env.items()
    }


def resolve_path(path):
    """Resolve links in the existing part of ``path``.

    The non-existent tail is appended unchanged, so the result names
    the same location without passing through a symlink or junction.
    """
    path = normalize_windows_path(path)
    tail = []
    current = path
    while not current.exists() and not current.is_symlink():
        if current.parent == current:
            break
        tail.append(current.name)
        current = current.parent
    resolved = normalize_windows_path(os.path.realpath(current))
    for name in reversed(tail):
        resolved = resolved / name
    return normalize_windows_path(resolved)


def ensure_dir(path, parents=False, exist_ok=False):
    """``Path.mkdir`` that works through Windows junctions.

    Semantics match ``mkdir``: with ``exist_ok`` an existing
    directory is fine, otherwise ``FileExistsError`` is raised.
    Returns the resolved directory path.
    """
    resolved = resolve_path(path)
    if resolved.is_dir():
        if exist_ok:
            return resolved
        raise FileExistsError(17, "File exists", str(path))
    try:
        resolved.mkdir(parents=parents, exist_ok=exist_ok)
    except FileExistsError:
        # A parallel section may have created it, or Windows raised
        # WinError 183 through a junction. Re-resolve and accept an
        # existing directory when the caller allowed it; retry once
        # on the resolved path when it still does not exist.
        resolved = resolve_path(path)
        if resolved.is_dir():
            if exist_ok:
                return resolved
            raise
        resolved.mkdir(parents=parents, exist_ok=exist_ok)
    return resolved


def clear_directory(path):
    """Remove a generated directory tree, link or file if present.

    A link is unlinked itself, never followed into its target: clearing
    an owned output that was replaced by a link must not delete data
    outside the import tree.
    """
    path = Path(path)
    if path.is_symlink() or path.is_file():
        path.unlink()
    elif path.is_dir():
        shutil.rmtree(path)


def _open_lock_file(path):
    """Open a lock file so Windows can still delete it while held.

    A plain Python open denies delete sharing, so a held lock file
    blocks cleanup of its folder (WinError 32) even though the lock
    itself is advisory. CreateFileW with FILE_SHARE_DELETE keeps the
    advisory lock while letting the file be removed.
    """
    if os.name != "nt":
        return path.open("a+b")
    import ctypes
    import msvcrt
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    create_file = kernel32.CreateFileW
    create_file.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        wintypes.DWORD,
        ctypes.c_void_p,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.HANDLE,
    ]
    create_file.restype = wintypes.HANDLE
    generic_read_write = 0x80000000 | 0x40000000
    share_all = 0x1 | 0x2 | 0x4  # READ | WRITE | DELETE
    open_always = 4
    handle = create_file(
        str(path), generic_read_write, share_all, None, open_always, 0, None
    )
    if handle == wintypes.HANDLE(-1).value:
        raise OSError(ctypes.get_last_error(), f"Cannot open lock file {path}")
    return os.fdopen(msvcrt.open_osfhandle(handle, os.O_RDWR), "a+b")


def acquire_exclusive_lock(path, blocking=False):
    """Take an OS advisory lock on ``path``; return the open handle.

    The lock is held by the open file description, so the OS releases
    it when the holder exits or crashes: a killed import never leaves
    a stale lock blocking its own retry, unlike a lock directory or
    pid file. The file itself is left in place (unlinking a held lock
    file would let a contender create a fresh inode and lock that
    instead). Raises ``RuntimeError`` naming the lock when another
    holder has it and ``blocking`` is false.
    """
    path = Path(path)
    ensure_dir(path.parent, parents=True, exist_ok=True)
    handle = _open_lock_file(path)
    try:
        if os.name == "nt":
            import msvcrt

            handle.seek(0)
            if not handle.read(1):
                handle.write(b"\0")
                handle.flush()
            handle.seek(0)
            while True:
                try:
                    msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
                    break
                except OSError:
                    if not blocking:
                        raise
                    time.sleep(0.1)
        else:
            import fcntl

            fcntl.flock(
                handle.fileno(),
                fcntl.LOCK_EX if blocking else fcntl.LOCK_EX | fcntl.LOCK_NB,
            )
    except OSError as error:
        handle.close()
        raise RuntimeError(
            f"Another Atlas import is already using {path.parent}; "
            "wait for it to finish before starting another import "
            f"against the same work folder (lock: {path})."
        ) from error
    return handle


@contextlib.contextmanager
def exclusive_lock(path, blocking=False):
    """Hold :func:`acquire_exclusive_lock` for the block's duration."""
    handle = acquire_exclusive_lock(path, blocking=blocking)
    try:
        yield handle
    finally:
        handle.close()
