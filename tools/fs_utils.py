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
import random
from pathlib import Path
import shutil
import subprocess
import threading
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


# -- child processes ---------------------------------------------------------
# Windows can fail a helper before its own code runs when many emulated
# x64 processes start under memory/desktop-heap pressure.  The observed
# case was dotnet.exe dying with STATUS_DLL_INIT_FAILED (0xc0000142) and
# Windows showing a modal Application Error dialog, which blocked the
# import until dismissed and then failed the whole section.  CREATE_NO_WINDOW
# does not suppress that dialog.  SetErrorMode is inherited at process
# creation, so set the no-dialog flags only around Popen and restore the
# parent mode immediately afterwards; a lock makes that safe across the
# importer's parallel branches.  Retries are deliberately narrow: only
# known transient startup/resource statuses, only for callers that declare
# the command idempotent, and never for architecture/corruption statuses
# such as STATUS_INVALID_IMAGE_FORMAT (0xc000007b).
WINDOWS_TRANSIENT_CHILD_STATUSES = {
    0xC0000017,  # STATUS_NO_MEMORY
    0xC000009A,  # STATUS_INSUFFICIENT_RESOURCES
    0xC0000142,  # STATUS_DLL_INIT_FAILED
    0xC000026B,  # STATUS_DLL_INIT_FAILED_LOGOFF (shutdown race)
}
WINDOWS_TRANSIENT_SPAWN_ERRORS = {
    8,     # ERROR_NOT_ENOUGH_MEMORY
    1114,  # ERROR_DLL_INIT_FAILED
    1455,  # ERROR_COMMITMENT_LIMIT
}
_CHILD_SPAWN_LOCK = threading.Lock()


def windows_status(returncode):
    """Unsigned Windows NTSTATUS for a subprocess return code, or None."""
    if not isinstance(returncode, int) or returncode == 0:
        return None
    return returncode & 0xFFFFFFFF


def is_transient_child_failure(returncode=None, error=None):
    if error is not None:
        code = getattr(error, "winerror", None) or getattr(error, "errno", None)
        return code in WINDOWS_TRANSIENT_SPAWN_ERRORS
    return windows_status(returncode) in WINDOWS_TRANSIENT_CHILD_STATUSES


def format_child_status(returncode):
    status = windows_status(returncode)
    if status is not None and status >= 0x80000000:
        return f"exit 0x{status:08x}"
    return f"exit {returncode}"


@contextlib.contextmanager
def _windows_child_error_mode():
    if os.name != "nt":
        yield
        return
    import ctypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    set_error_mode = kernel32.SetErrorMode
    set_error_mode.argtypes = [ctypes.c_uint]
    set_error_mode.restype = ctypes.c_uint
    get_error_mode = kernel32.GetErrorMode
    get_error_mode.argtypes = []
    get_error_mode.restype = ctypes.c_uint
    # SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX |
    # SEM_NOOPENFILEERRORBOX.  Preserve any flags the parent already had.
    no_dialogs = 0x0001 | 0x0002 | 0x8000
    with _CHILD_SPAWN_LOCK:
        previous = get_error_mode()
        set_error_mode(previous | no_dialogs)
        try:
            yield
        finally:
            set_error_mode(previous)


def popen_child(command, **kwargs):
    """Popen with Windows helper dialogs suppressed for the child."""
    if os.name == "nt":
        kwargs["creationflags"] = kwargs.get("creationflags", 0) | getattr(
            subprocess, "CREATE_NO_WINDOW", 0x08000000
        )
    with _windows_child_error_mode():
        return subprocess.Popen(command, **kwargs)


def run_child(command, *, retry_transient=False, attempts=4, logger=None,
              before_retry=None, sleep=time.sleep, **kwargs):
    """Run an idempotent helper, retrying transient Windows startup death.

    ``before_retry(attempt, returncode_or_error)`` may clear partial output
    in a caller-owned temporary destination.  Non-transient failures and
    ``check=True`` semantics are preserved: after retries are exhausted a
    CalledProcessError is raised when check is true, otherwise the final
    CompletedProcess is returned.  Spawn OSErrors are retried only for the
    transient Windows codes above.
    """
    check = kwargs.pop("check", False)
    input_data = kwargs.pop("input", None)
    timeout = kwargs.pop("timeout", None)
    if kwargs.pop("capture_output", False):
        kwargs.setdefault("stdout", subprocess.PIPE)
        kwargs.setdefault("stderr", subprocess.PIPE)
    command = normalize_command(command)
    if "env" in kwargs:
        kwargs["env"] = normalize_env(kwargs["env"])
    total = max(1, attempts if retry_transient else 1)
    for attempt in range(1, total + 1):
        started = time.monotonic()
        try:
            process = popen_child(command, **kwargs)
        except OSError as error:
            if attempt >= total or not is_transient_child_failure(error=error):
                raise
            if logger:
                logger(
                    f"helper failed to start ({error}); retrying "
                    f"({attempt + 1}/{total})"
                )
            if before_retry:
                before_retry(attempt, error)
            sleep((2 ** (attempt - 1)) + random.uniform(0, 0.5))
            continue
        try:
            stdout, stderr = process.communicate(input=input_data, timeout=timeout)
        except subprocess.TimeoutExpired:
            process.kill()
            stdout, stderr = process.communicate()
            raise subprocess.TimeoutExpired(
                command, timeout, output=stdout, stderr=stderr
            )
        elapsed = time.monotonic() - started
        result = subprocess.CompletedProcess(
            command, process.returncode, stdout, stderr
        )
        if (
            attempt < total
            and elapsed <= 30
            and is_transient_child_failure(returncode=process.returncode)
        ):
            if logger:
                logger(
                    "helper died during Windows startup "
                    f"({format_child_status(process.returncode)}); retrying "
                    f"({attempt + 1}/{total})"
                )
            if before_retry:
                before_retry(attempt, process.returncode)
            sleep((2 ** (attempt - 1)) + random.uniform(0, 0.5))
            continue
        if check and process.returncode:
            raise subprocess.CalledProcessError(
                process.returncode, command, output=stdout, stderr=stderr
            )
        return result
