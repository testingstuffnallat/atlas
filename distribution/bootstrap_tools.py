#!/usr/bin/env python3
"""Prepare app-private extraction dependencies. Never reads the game or its data.

Network access occurs only with --download-tools. Every standalone archive has a
checked-in version and checksum. No administrator access/global install is used.
"""

from __future__ import annotations
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import random
import re
import shutil
import signal
import stat
import subprocess
import contextlib
import sys
import sysconfig
import tarfile
import threading
import time
import urllib.parse
import urllib.request
import zipfile

def normalize_windows_path(path):
    """Ordinary spelling of a Windows verbatim drive/UNC path.

    Local copy: bootstrap is standalone. Keep semantics identical
    to tools/fs_utils.normalize_windows_path.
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
    return {key: _normalize_arg(value) for key, value in env.items()}


# Standalone copy of tools/fs_utils child-process handling: bootstrap
# cannot import tools.  Keep transient statuses and dialog suppression
# semantics identical.
WINDOWS_TRANSIENT_CHILD_STATUSES = {0xC0000017, 0xC000009A, 0xC0000142, 0xC000026B}
WINDOWS_TRANSIENT_SPAWN_ERRORS = {8, 1114, 1455}
_CHILD_SPAWN_LOCK = threading.Lock()


def is_transient_child_failure(returncode=None, error=None):
    if error is not None:
        return (getattr(error, "winerror", None) or getattr(error, "errno", None)) in WINDOWS_TRANSIENT_SPAWN_ERRORS
    return isinstance(returncode, int) and (returncode & 0xFFFFFFFF) in WINDOWS_TRANSIENT_CHILD_STATUSES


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
    no_dialogs = 0x0001 | 0x0002 | 0x8000
    with _CHILD_SPAWN_LOCK:
        previous = get_error_mode()
        set_error_mode(previous | no_dialogs)
        try:
            yield
        finally:
            set_error_mode(previous)


def popen_child(command, **kwargs):
    if os.name == "nt":
        kwargs["creationflags"] = kwargs.get("creationflags", 0) | getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000)
    with _windows_child_error_mode():
        return subprocess.Popen(command, **kwargs)


def run_child(command, *, retry_transient=True, attempts=4, logger=None, sleep=time.sleep, **kwargs):
    check = kwargs.pop("check", False)
    timeout = kwargs.pop("timeout", None)
    input_data = kwargs.pop("input", None)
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
                logger(f"helper failed to start ({error}); retrying ({attempt + 1}/{total})")
            sleep((2 ** (attempt - 1)) + random.uniform(0, 0.5))
            continue
        try:
            stdout, stderr = process.communicate(input=input_data, timeout=timeout)
        except subprocess.TimeoutExpired:
            process.kill()
            stdout, stderr = process.communicate()
            raise subprocess.TimeoutExpired(command, timeout, output=stdout, stderr=stderr)
        elapsed = time.monotonic() - started
        result = subprocess.CompletedProcess(command, process.returncode, stdout, stderr)
        if attempt < total and elapsed <= 30 and is_transient_child_failure(returncode=process.returncode):
            if logger:
                logger(f"helper died during Windows startup (exit 0x{process.returncode & 0xFFFFFFFF:08x}); retrying ({attempt + 1}/{total})")
            sleep((2 ** (attempt - 1)) + random.uniform(0, 0.5))
            continue
        if check and process.returncode:
            raise subprocess.CalledProcessError(process.returncode, command, output=stdout, stderr=stderr)
        return result


BASE = normalize_windows_path(Path(__file__).resolve().parent)

# Stat-before-read caps for bootstrap's own small authored/state files
# and tool logs. Downloads and archives have their own checksum and
# extraction limits below.
MAX_BOOTSTRAP_JSON_BYTES = 4 * 1024 * 1024
MAX_BOOTSTRAP_SOURCE_BYTES = 64 * 1024 * 1024
MAX_TOOL_LOG_RETURN_BYTES = 16 * 1024 * 1024


def read_json_capped(path, limit=MAX_BOOTSTRAP_JSON_BYTES):
    path = Path(path)
    if path.is_symlink() or not path.is_file() or path.stat().st_size > limit:
        raise ValueError(f"Missing or oversized JSON file: {path.name}")
    with path.open("rb") as stream:
        raw = stream.read(limit + 1)
    if len(raw) > limit:
        raise ValueError(f"Oversized JSON file: {path.name}")
    return json.loads(raw.decode("utf-8-sig"))


def sha256_capped(path, limit=MAX_BOOTSTRAP_SOURCE_BYTES):
    path = Path(path)
    if path.is_symlink() or not path.is_file() or path.stat().st_size > limit:
        raise ValueError(f"Missing or oversized source file: {path.name}")
    digest = hashlib.sha256()
    total = 0
    with path.open("rb") as stream:
        while True:
            chunk = stream.read(1024 * 1024)
            if not chunk:
                break
            total += len(chunk)
            if total > limit:
                raise ValueError(f"Oversized source file: {path.name}")
            digest.update(chunk)
    return digest.hexdigest()


def read_log_tail(path, limit=MAX_TOOL_LOG_RETURN_BYTES):
    path = Path(path)
    size = path.stat().st_size
    with path.open("rb") as stream:
        if size > limit:
            stream.seek(size - limit)
        raw = stream.read(limit + 1)
    return raw.decode("utf-8-sig", errors="replace")


CATALOG = read_json_capped(BASE / "tool-catalog.json")
ALLOWED_HOSTS = {"github.com", "builds.dotnet.microsoft.com", "api.github.com"}

# Single definitions for the authored helper file sets and rasterizers.
# Packaging, CI preparation and bootstrap all import these instead of
# re-listing the same names (each copy was a drift site).
RASTERIZER_NAMES = (
    "raster_mesh_depth",
    "raster_cave_intervals",
    "build_small_caves",
    "build_view_mesh",
)
TERRAIN_HELPER_FILES = (
    "TerrainProbe.dll",
    "TerrainProbe.deps.json",
    "TerrainProbe.runtimeconfig.json",
)
TERRAIN_PROBE_FILES = frozenset(
    TERRAIN_HELPER_FILES
    + tuple("below-zero/" + name for name in TERRAIN_HELPER_FILES)
)
SCHEMA_PROBE_FILES = (
    "SchemaProbe.dll",
    "SchemaProbe.deps.json",
    "SchemaProbe.runtimeconfig.json",
    "Mono.Cecil.dll",
    "ICSharpCode.Decompiler.dll",
)
SCHEMA_PROBE_REQUIRED = (
    "SchemaProbe.dll",
    "Mono.Cecil.dll",
    "ICSharpCode.Decompiler.dll",
    "SchemaProbe.runtimeconfig.json",
)
# Platforms with both a pinned Python and a pinned .NET runtime. Packaging
# choices and bootstrap support derive from the catalog, not a second list.
SUPPORTED_PLATFORMS = tuple(
    sorted(
        set(CATALOG["python"]["runtimes"]) & set(CATALOG["dotnet"]["runtimes"])
    )
)
HELPER_STAMP_NAME = ".atlas-helper-source.json"


def compiler_command(compiler, source, output, obj=None):
    """The one C++17 helper compile command (packaging and bootstrap)."""
    if Path(compiler).stem.lower() == "cl":
        command = [
            compiler,
            "/nologo",
            "/std:c++17",
            "/O2",
            "/EHsc",
            str(source),
            "/Fe:" + str(output),
        ]
        if obj is not None:
            command.append("/Fo:" + str(obj))
        return command
    return [
        compiler,
        "-O3",
        "-std=c++17",
        *([] if os.name == "nt" else ["-pthread"]),
        str(source),
        "-o",
        str(output),
    ]


def helper_source_files(project_dir):
    """Authored sources a published .NET helper is built from."""
    project_dir = Path(project_dir)
    return sorted(
        p
        for p in project_dir.iterdir()
        if p.is_file() and p.suffix.lower() in (".cs", ".csproj")
    ) if project_dir.is_dir() else []


def helper_source_digest(source_files):
    digest = hashlib.sha256()
    for path in source_files:
        digest.update(Path(path).name.encode())
        digest.update(b"\0")
        # Streamed and capped; digest value is unchanged.
        with Path(path).open("rb") as stream:
            total = 0
            while True:
                chunk = stream.read(1024 * 1024)
                if not chunk:
                    break
                total += len(chunk)
                if total > MAX_BOOTSTRAP_SOURCE_BYTES:
                    raise ValueError(f"Oversized source file: {Path(path).name}")
                digest.update(chunk)
        digest.update(b"\0")
    return digest.hexdigest()


def write_helper_stamp(published_dir, source_files):
    """Record which source a published helper was built/downloaded for."""
    source_files = [Path(p) for p in source_files if Path(p).is_file()]
    if not source_files:
        return
    stamp = Path(published_dir) / HELPER_STAMP_NAME
    stamp.parent.mkdir(parents=True, exist_ok=True)
    # Hash the helper files themselves: a stamp alone must not make
    # a corrupted/replaced helper trustworthy.
    helper_hashes = {}
    for path in sorted(Path(published_dir).rglob("*")):
        if path.is_file() and path.name != HELPER_STAMP_NAME:
            helper_hashes[path.relative_to(published_dir).as_posix()] = (
                hashlib.sha256(path.read_bytes()).hexdigest()
            )
    stamp.write_text(
        json.dumps(
            {
                "source_sha256": helper_source_digest(source_files),
                "sources": [p.name for p in source_files],
                "helper_sha256": helper_hashes,
            },
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )


def helper_stale(helper_files, source_files, stamp_dir=None):
    """True when a published helper predates its authored source.

    A stamp written at build/download time is authoritative (content
    hashes survive checkouts that reset mtimes). Without a stamp --
    a manual ``dotnet publish`` -- fall back to the rasterizer rule:
    source newer than the helper means stale. No source means the
    shipped helper is trusted, as in packaged releases, which ship
    helpers without their source; packaging stamps the shipped
    helper so a copy in a source checkout is checked by content,
    not mtime.
    """
    helper_files = [Path(p) for p in helper_files]
    source_files = [Path(p) for p in source_files if Path(p).is_file()]
    if not source_files:
        return False
    if not all(p.is_file() for p in helper_files):
        return True
    stamp_dir = Path(stamp_dir) if stamp_dir else helper_files[0].parent
    stamp = stamp_dir / HELPER_STAMP_NAME
    if stamp.is_file():
        try:
            document = read_json_capped(stamp)
            recorded = document["source_sha256"]
            helper_hashes = document.get("helper_sha256")
        except (ValueError, KeyError, TypeError):
            return True
        if recorded != helper_source_digest(source_files):
            return True
        if not isinstance(helper_hashes, dict) or not helper_hashes:
            return True
        for helper in helper_files:
            try:
                relative = helper.relative_to(stamp_dir).as_posix()
            except ValueError:
                return True
            expected = helper_hashes.get(relative)
            if expected is None:
                return True
            if hashlib.sha256(helper.read_bytes()).hexdigest() != expected:
                return True
        return False
    newest_source = max(p.stat().st_mtime for p in source_files)
    oldest_helper = min(p.stat().st_mtime for p in helper_files)
    return newest_source > oldest_helper


class SetupError(RuntimeError):
    pass


class Cancelled(SetupError):
    pass


class PythonBaseUnusable(SetupError):
    """The selected Python base cannot bootstrap an environment.

    ``main`` retains this as ``code: python_base_unusable`` on the
    structured error event (exit status unchanged) so the caller can
    retry once with a private Python. A private base that fails is a
    plain SetupError instead: there is no further retry.
    """

    code = "python_base_unusable"

    def __init__(self, message, source="automatic", python=None):
        super().__init__(message)
        self.source = source
        self.python = python


def format_duration(seconds):
    """Human duration, mirroring importer/timing.py (bootstrap is standalone)."""
    seconds = max(0.0, float(seconds))
    if seconds < 10:
        return f"{seconds:.1f}s"
    if seconds < 60:
        return f"{seconds:.0f}s"
    if seconds < 3600:
        return f"{int(seconds // 60)}m {int(seconds % 60):02d}s"
    return f"{int(seconds // 3600)}h {int(seconds % 3600 // 60):02d}m"


def helper_needs_build(helper, source):
    """True when a terrain helper is missing or older than its source.

    Source checkouts keep compiled helpers in bin/ across pulls; a
    helper that merely exists can predate the options the importer
    passes it (build_view_mesh rejected --threads with "Unknown mesh
    option" mid-import). Packaged releases ship helpers without the
    C++ sources, so a present helper with no source is trusted.
    """
    if not helper.is_file():
        return True
    if not source.is_file():
        return False
    # Shared headers beside the source are part of the helper too:
    # editing terrain_mesh_io.h alone must not leave a stale binary.
    sources = [source, *sorted(source.parent.glob("*.h"))]
    return any(
        path.stat().st_mtime > helper.stat().st_mtime for path in sources
    )


class Reporter:
    def __init__(self, json_output=False, cancel_file=None):
        self.json_output = json_output
        self.cancel_file = Path(cancel_file) if cancel_file else None
        self.started = time.monotonic()

    def elapsed(self):
        return time.monotonic() - self.started

    def check(self):
        if self.cancel_file and self.cancel_file.exists():
            raise Cancelled("Tool setup cancelled.")

    def emit(self, stage, message, **extra):
        self.check()
        extra.setdefault("elapsed_seconds", round(self.elapsed(), 3))
        record = dict(event="progress", stage=stage, message=message, **extra)
        print(json.dumps(record) if self.json_output else message, flush=True)


class SafeRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        check_url(newurl)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def check_url(url):
    parsed = urllib.parse.urlparse(url)
    host = (parsed.hostname or "").lower()
    if parsed.scheme != "https" or not (
        host in ALLOWED_HOSTS or host.endswith(".githubusercontent.com")
    ):
        raise SetupError("Refusing a download outside the approved HTTPS tool hosts.")


def hash_matches(path, entry):
    algorithm = "sha512" if "sha512" in entry else "sha256"
    h = hashlib.new(algorithm)
    with Path(path).open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest().lower() == entry[algorithm].lower()


# Verify the pinned artifact before installation; incomplete downloads must not become reusable tools.
MAX_DOWNLOAD_BYTES = 1024**3


def download(entry, cache, reporter):
    reporter.check()
    check_url(entry["url"])
    cache = Path(cache)
    cache.mkdir(parents=True, exist_ok=True)
    file = cache / entry["filename"]
    if file.is_file() and hash_matches(file, entry):
        reporter.emit("download", "Reusing Cached Download " + entry["filename"])
        return file
    download_started = time.monotonic()
    temporary = file.with_suffix(file.suffix + ".part")
    reporter.emit("download", "Downloading " + entry["filename"])
    last_error = None
    for attempt in range(3):
        reporter.check()
        # Resume a partial download when the server honours Range; the
        # checksum still decides whether the result is usable.
        existing = temporary.stat().st_size if temporary.is_file() else 0
        if existing > MAX_DOWNLOAD_BYTES:
            temporary.unlink()
            existing = 0
        headers = {"User-Agent": "Atlas-Setup/1"}
        if existing:
            headers["Range"] = f"bytes={existing}-"
        request = urllib.request.Request(entry["url"], headers=headers)
        try:
            opener = urllib.request.build_opener(SafeRedirect)
            with opener.open(request, timeout=60) as response:
                resumed = existing and getattr(response, "status", 200) == 206
                read = existing if resumed else 0
                total = int(response.headers.get("Content-Length", "0")) + read
                if total > MAX_DOWNLOAD_BYTES:
                    raise SetupError("Tool download exceeds the supported size.")
                last = time.monotonic()
                with temporary.open("ab" if resumed else "wb") as f:
                    while True:
                        reporter.check()
                        chunk = response.read(1024 * 1024)
                        if not chunk:
                            break
                        read += len(chunk)
                        if read > MAX_DOWNLOAD_BYTES:
                            raise SetupError(
                                "Tool download exceeds the supported size."
                            )
                        f.write(chunk)
                        if time.monotonic() - last > 1:
                            reporter.emit(
                                "download",
                                entry["filename"],
                                completed=read,
                                total=total,
                            )
                            last = time.monotonic()
            if not hash_matches(temporary, entry):
                # A complete but wrong file will never become right by
                # resuming; discard it and retry from scratch once more.
                temporary.unlink(missing_ok=True)
                raise SetupError(
                    "Checksum verification failed for " + entry["filename"]
                )
            temporary.replace(file)
            reporter.emit(
                "download",
                "Finished Downloading "
                + entry["filename"]
                + " in "
                + format_duration(time.monotonic() - download_started),
            )
            return file
        except Cancelled:
            raise
        except urllib.error.HTTPError as error:
            last_error = error
            if error.code == 416 and temporary.is_file():
                # Range not satisfiable: the .part is already complete
                # (or longer than the resource). Resuming it can never
                # succeed, so discard and retry from scratch instead
                # of repeating the same 416.
                temporary.unlink(missing_ok=True)
            if attempt < 2:
                reporter.emit(
                    "download",
                    f"Retrying {entry['filename']} After a Download Error",
                )
                time.sleep(2**attempt)
        except Exception as error:  # network, HTTP and checksum failures retry
            last_error = error
            if attempt < 2:
                reporter.emit(
                    "download",
                    f"Retrying {entry['filename']} After a Download Error",
                )
                time.sleep(2**attempt)
    raise SetupError(
        f"Downloading {entry['filename']} failed after retries: {last_error}"
    )


# Reject archive members that would escape the app-private extraction directory.
WINDOWS_RESERVED = {"CON", "PRN", "AUX", "NUL"} | {
    f"{prefix}{number}" for prefix in ("COM", "LPT") for number in range(1, 10)
}


def safe_path(root, name):
    posix = PurePosixPath(name.replace("\\", "/"))
    # Windows rules apply on every platform: an archive that is
    # unsafe on Windows must not install differently elsewhere.
    unsafe_part = any(
        part.split(".")[0].upper() in WINDOWS_RESERVED
        or part != part.rstrip(". ")
        or any(char in part for char in '<>:"|?*')
        or any(ord(char) < 32 for char in part)
        for part in posix.parts
    )
    if posix.is_absolute() or ".." in posix.parts or unsafe_part:
        raise SetupError("Unsafe path in tool archive: " + name)
    path = root.joinpath(*posix.parts)
    if not path.resolve().is_relative_to(root.resolve()):
        raise SetupError("Archive path escapes destination: " + name)
    return path


# Bound both logical extracted bytes and member counts, including hardlinks.
MAX_UNPACK_BYTES = 2 * 1024**3
MAX_MEMBER_BYTES = 512 * 1024**2
MAX_ARCHIVE_MEMBERS = 100000


def _filesystem_case_insensitive(destination):
    """Whether destination folds case, probed on that filesystem.

    The pinned Linux Python archive legitimately contains terminfo
    case variants that coexist on case-sensitive filesystems but
    would collide on case-insensitive ones.
    """
    probe = destination / f".atlas-case-probe-{os.getpid()}-{time.time_ns()}"
    try:
        probe.write_bytes(b"")
        return probe.with_name(probe.name.upper()).exists()
    except OSError:
        return os.name == "nt" or sys.platform == "darwin"
    finally:
        try:
            probe.unlink()
        except OSError:
            pass


def unpack(archive, destination, reporter):
    """Extract bounded data archives, retaining only safe runtime links."""
    destination = Path(destination)
    if destination.is_symlink():
        raise SetupError("Archive destination must not be a link.")
    destination.mkdir(parents=True, exist_ok=True)
    total = count = 0
    seen = set()
    case_insensitive = _filesystem_case_insensitive(destination)

    def claim(path):
        relative = str(path.relative_to(destination))
        key = relative.casefold() if case_insensitive else relative
        if key in seen:
            raise SetupError("Archive members collide: " + relative)
        seen.add(key)

    def reserve(size):
        nonlocal total, count
        count += 1
        if count > MAX_ARCHIVE_MEMBERS or size < 0 or size > MAX_MEMBER_BYTES:
            raise SetupError(
                "Tool archive exceeds the supported member count or file size."
            )
        total += size
        if total > MAX_UNPACK_BYTES:
            raise SetupError("Tool archive exceeds the unpacked size limit.")

    if zipfile.is_zipfile(archive):
        with zipfile.ZipFile(archive) as z:
            for member in z.infolist():
                reporter.check()
                reserve(member.file_size)
                path = safe_path(destination, member.filename)
                claim(path)
                mode = member.external_attr >> 16
                if stat.S_ISLNK(mode):
                    raise SetupError("Unexpected link in ZIP archive.")
                if member.is_dir():
                    path.mkdir(parents=True, exist_ok=True)
                    continue
                path.parent.mkdir(parents=True, exist_ok=True)
                written = 0
                with z.open(member) as source, path.open("wb") as target:
                    while block := source.read(1024 * 1024):
                        reporter.check()
                        written += len(block)
                        if written > member.file_size:
                            raise SetupError(
                                "Archive member exceeds its declared size."
                            )
                        target.write(block)
                if written != member.file_size:
                    raise SetupError("Truncated archive member.")
                if mode & 0o111:
                    path.chmod(path.stat().st_mode | 0o111)
    else:
        if not hasattr(tarfile, "data_filter"):
            raise SetupError(
                "Safe archive extraction requires Python 3.12+ or a supported Python with tarfile.data_filter."
            )
        sizes = {}
        with tarfile.open(archive, "r:*") as tar:
            for member in tar:
                reporter.check()
                path = safe_path(destination, member.name)
                claim(path)
                if not (
                    member.isfile()
                    or member.isdir()
                    or member.issym()
                    or member.islnk()
                ):
                    raise SetupError("Unexpected special file in tool archive.")
                size = member.size
                if member.islnk():
                    if member.linkname not in sizes:
                        raise SetupError(
                            "Archive hardlink target must precede the link."
                        )
                    size = sizes[member.linkname]
                reserve(size)
                if member.isfile() or member.islnk():
                    sizes[member.name] = size
                if member.issym() or member.islnk():
                    target = (
                        path.parent if member.issym() else destination
                    ) / member.linkname
                    if Path(
                        member.linkname
                    ).is_absolute() or not target.resolve().is_relative_to(
                        destination.resolve()
                    ):
                        raise SetupError("Archive link escapes destination.")
                tar.extract(member, path=destination, set_attrs=True, filter="data")


def _replace_with_retry(source, target):
    # Windows rename can transiently fail while antivirus or an
    # open handle holds the target; retry briefly, then surface.
    for attempt in range(10):
        try:
            source.replace(target)
            return
        except PermissionError:
            if attempt == 9:
                raise
            time.sleep(0.2 * (attempt + 1))


def swap_directory(staging, target):
    """Move staging into place, keeping the old tree until the
    new one lands so a failed swap restores it."""
    backup = target.with_name(target.name + ".previous")
    if backup.exists():
        shutil.rmtree(backup)
    had_target = target.exists()
    if had_target:
        _replace_with_retry(target, backup)
    try:
        _replace_with_retry(staging, target)
    except BaseException:
        if had_target and backup.exists() and not target.exists():
            _replace_with_retry(backup, target)
        raise
    if backup.exists():
        shutil.rmtree(backup, ignore_errors=True)


def install_archive(entry, cache, target, reporter, marker):
    started = time.monotonic()
    archive = download(entry, cache / "downloads", reporter)
    temporary = target.with_name(target.name + ".installing")
    if temporary.exists():
        shutil.rmtree(temporary)
    temporary.mkdir(parents=True)
    try:
        unpack(archive, temporary, reporter)
        if not any(temporary.rglob(marker)):
            raise SetupError("Downloaded archive did not contain " + marker)
        swap_directory(temporary, target)
    finally:
        if temporary.exists():
            shutil.rmtree(temporary)
    reporter.emit(
        "tools",
        "Finished Installing "
        + marker
        + " in "
        + format_duration(time.monotonic() - started),
    )
    return next(target.rglob(marker))


def _normalize_architecture(machine, platform_name=None):
    """Interpreter architecture, preferring sysconfig's platform.

    Under Windows ARM64 emulation an x64 Python reports
    platform.machine() as ARM64 (the native host) but
    sysconfig.get_platform() as win-amd64 (the interpreter), and
    package/tool compatibility follows the interpreter. Ambiguous
    platforms such as macOS universal2 fall back to the machine,
    which then describes the running process.
    """
    suffix = str(platform_name or "").strip().lower().rsplit("-", 1)[-1]
    if suffix in ("x86_64", "amd64", "x64"):
        return "x64"
    if suffix in ("arm64", "aarch64"):
        return "arm64"
    machine = str(machine or "").strip().lower()
    if machine in ("x86_64", "amd64", "x64"):
        return "x64"
    if machine in ("arm64", "aarch64"):
        return "arm64"
    return None


def _interpreter_architecture():
    """Architecture of this Python interpreter (not the host)."""
    return _normalize_architecture(platform.machine(), sysconfig.get_platform())


def _host_architecture():
    """Native host architecture, for choosing compiler host folders.

    This deliberately stays machine-based: on Windows ARM64 the
    native MSVC Hostarm64 compiler is preferred even when this
    Python itself is x64 running under emulation.
    """
    return _normalize_architecture(platform.machine())


def rid():
    architecture = _interpreter_architecture()
    system = {"Darwin": "osx", "Linux": "linux", "Windows": "win"}.get(
        platform.system()
    )
    if architecture is None or system is None:
        raise SetupError(
            "Unsupported operating system/CPU for the pinned extraction tools."
        )
    if system == "win" and architecture == "arm64":
        raise SetupError(
            "Windows ARM64 is not supported: the pinned AssetStudio, Python and .NET downloads have no win-arm64 builds. Use an x64 Atlas/Python/.NET environment under Windows emulation."
        )
    return system + "-" + architecture


def command_path(value, default):
    if value:
        path = normalize_windows_path(value).expanduser()
        if path.is_file():
            return str(normalize_windows_path(path.resolve()))
        located = shutil.which(value)
        if located:
            return str(normalize_windows_path(Path(located).resolve()))
        raise SetupError("Executable does not exist: " + value)
    located = shutil.which(default)
    return str(normalize_windows_path(Path(located).resolve())) if located else None


def environment(dotnet=None):
    env = normalize_env(dict(
        os.environ,
        DOTNET_ROLL_FORWARD="Major",
        DOTNET_CLI_TELEMETRY_OPTOUT="1",
        DOTNET_NOLOGO="1",
    ))
    if dotnet:
        env["DOTNET_ROOT"] = str(normalize_windows_path(dotnet).parent)
    return env


def run(command, reporter, log, env=None):
    for attempt in range(1, 5):
        started = time.monotonic()
        try:
            return _run_once(command, reporter, log, env=env)
        except SetupError as error:
            code = getattr(error, "child_returncode", None)
            if attempt >= 4 or time.monotonic() - started > 30 or not is_transient_child_failure(returncode=code):
                raise
            reporter.emit("tools", f"Helper died during Windows startup (exit 0x{code & 0xFFFFFFFF:08x}); retrying ({attempt + 1}/4)")
            time.sleep((2 ** (attempt - 1)) + random.uniform(0, 0.5))
        except OSError as error:
            if attempt >= 4 or not is_transient_child_failure(error=error):
                raise
            reporter.emit("tools", f"Helper failed to start ({error}); retrying ({attempt + 1}/4)")
            time.sleep((2 ** (attempt - 1)) + random.uniform(0, 0.5))


def _run_once(command, reporter, log, env=None):
    reporter.check()
    command = normalize_command(command)
    log = normalize_windows_path(log)
    env = normalize_env(env)
    log.parent.mkdir(parents=True, exist_ok=True)
    kwargs = (
        {"start_new_session": True}
        if os.name != "nt"
        else {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
    )
    with log.open("w", encoding="utf-8") as output:
        process = popen_child(
            [str(x) for x in command],
            stdout=output,
            stderr=subprocess.STDOUT,
            env=env,
            **kwargs,
        )
        try:
            while process.poll() is None:
                reporter.check()
                time.sleep(0.15)
        except BaseException:
            if process.poll() is None:
                if os.name == "nt":
                    run_child(
                        ["taskkill", "/PID", str(process.pid), "/T", "/F"],
                        capture_output=True,
                        retry_transient=False,
                    )
                else:
                    os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    if os.name != "nt":
                        os.killpg(process.pid, signal.SIGKILL)
                    else:
                        process.kill()
                    process.wait()
            raise
    if process.returncode:
        tail = read_log_tail(log, 65536)[-4000:]
        error = SetupError("Tool step failed; log: " + str(log) + "\n" + tail)
        error.child_returncode = process.returncode
        raise error
    return read_log_tail(log)


def python_ready(python):
    versions = tuple(
        CATALOG["python_packages"][name] for name in ("numpy", "shapely", "Pillow")
    )
    probe = (
        "import sys,numpy,shapely,PIL; "
        "ok=(3,10)<=sys.version_info[:2]<=(3,13) and "
        "(numpy.__version__,shapely.__version__,PIL.__version__)=="
        + repr(versions)
        + "; print(sys.executable); sys.exit(0 if ok else 1)"
    )
    try:
        return (
            run_child(
                [str(python), "-c", probe], capture_output=True, text=True, timeout=30
            ).returncode
            == 0
        )
    except (OSError, subprocess.TimeoutExpired):
        return False



# --- C++ compiler discovery for source-build terrain helpers -------------
# cl.exe is not on PATH outside a Developer prompt, so a plain PowerShell
# source build used to fail even with Visual Studio Build Tools installed.
# Locate MSVC through vswhere and capture the vcvarsall environment, which
# is what a Developer prompt would have set up.


def vswhere_candidates(env):
    """Standard vswhere.exe locations, best first."""
    roots = [env.get("ProgramFiles(x86)"), env.get("ProgramFiles")]
    found = []
    for root in roots:
        if not root:
            continue
        path = Path(root) / "Microsoft Visual Studio" / "Installer" / "vswhere.exe"
        if path not in found:
            found.append(path)
    return found


def parse_vswhere_output(text):
    """First installation path from `vswhere -property installationPath`."""
    for line in (text or "").splitlines():
        line = line.strip().strip('"')
        if line:
            return line
    return None


def version_key(path):
    """Numeric version sort key: 14.40 sorts above 14.9."""
    return tuple(
        int(part) if part.isdigit() else 0
        for part in re.split(r"[^0-9]+", Path(path).name)
        if part != ""
    )


def msvc_cl_candidates(install_root, host_arch="x64"):
    """cl.exe paths under a VS install, newest toolset first."""
    tools = Path(install_root) / "VC" / "Tools" / "MSVC"
    if not tools.is_dir():
        return []
    found = []
    for version in sorted(tools.iterdir(), key=version_key, reverse=True):
        for host in (host_arch, "x64", "x86"):
            candidate = version / "bin" / ("Host" + host) / "x64" / "cl.exe"
            if candidate.is_file() and candidate not in found:
                found.append(candidate)
    return found


def parse_set_output(text):
    """Parse `set` output (KEY=VALUE lines) into an environment dict."""
    env = {}
    for line in (text or "").splitlines():
        key, separator, value = line.partition("=")
        if separator and key and " " not in key:
            env[key] = value
    return env


def vcvars_environment(install_root, runner=run_child):
    """Environment vcvarsall.bat x64 would set, or None if unavailable."""
    bat = Path(install_root) / "VC" / "Auxiliary" / "Build" / "vcvarsall.bat"
    if not bat.is_file():
        return None
    try:
        result = runner(
            ["cmd", "/c", f'"{bat}" x64 >nul && set'],
            capture_output=True,
            text=True,
            timeout=120,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    if result.returncode != 0:
        return None
    env = parse_set_output(result.stdout)
    return env or None


def windows_sdk_environment(install_root, env):
    """INCLUDE/LIB for direct cl.exe use when vcvarsall capture fails."""
    include = []
    lib = []
    tools = Path(install_root) / "VC" / "Tools" / "MSVC"
    if tools.is_dir():
        for version in sorted(tools.iterdir(), key=version_key, reverse=True):
            if (version / "include").is_dir():
                include.append(str(version / "include"))
                if (version / "lib" / "x64").is_dir():
                    lib.append(str(version / "lib" / "x64"))
                break
    kits = Path(env.get("ProgramFiles(x86)", "")) / "Windows Kits" / "10"
    for kind, sink, parts in (
        ("Include", include, ("ucrt", "shared", "um", "winrt", "cppwinrt")),
        ("Lib", lib, ("ucrt/x64", "um/x64")),
    ):
        base = kits / kind
        if not base.is_dir():
            continue
        for version in sorted(base.iterdir(), key=version_key, reverse=True):
            added = [str(version / part) for part in parts if (version / part).is_dir()]
            if added:
                sink.extend(added)
                break
    if not include or not lib:
        return None
    return {"INCLUDE": os.pathsep.join(include), "LIB": os.pathsep.join(lib)}


def known_vs_roots(env):
    """Visual Studio install roots when vswhere is absent.

    Year folders are discovered, not hardcoded, so a future Visual
    Studio release is found without a code change.
    """
    roots = []
    for base in (env.get("ProgramFiles"), env.get("ProgramFiles(x86)")):
        if not base:
            continue
        vs_root = Path(base) / "Microsoft Visual Studio"
        years = (
            sorted(
                (p for p in vs_root.iterdir() if p.is_dir() and p.name.isdigit()),
                key=version_key,
                reverse=True,
            )
            if vs_root.is_dir()
            else []
        )
        for year in years:
            for edition in ("BuildTools", "Community", "Professional", "Enterprise"):
                roots.append(year / edition)
    return roots


def _msvc_from_install(install_root, env, runner, host_arch="x64"):
    candidates = msvc_cl_candidates(install_root, host_arch=host_arch)
    if not candidates:
        return None
    overlay = vcvars_environment(install_root, runner) or windows_sdk_environment(
        install_root, env
    )
    if overlay is None:
        return None
    return str(candidates[0]), overlay


def _probe_compiler(compiler, runner):
    """True when the compiler actually runs (broken MinGW does not)."""
    command = [compiler] if Path(compiler).stem.lower() == "cl" else [
        compiler,
        "--version",
    ]
    try:
        result = runner(command, capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired):
        return False
    return result.returncode == 0


def find_cpp_compiler(
    system=None, env=None, which=shutil.which, runner=run_child, probe=None
):
    """(compiler, environment overlay) or (None, {}).

    Working PATH compilers win; a PATH compiler that fails its probe
    (for example a broken MinGW) is skipped instead of failing the
    build. On Windows, fall back to MSVC located via vswhere (with
    the vcvarsall environment), a standalone LLVM clang, then
    well-known Visual Studio install roots.
    """
    env = os.environ if env is None else env
    system = platform.system() if system is None else system
    probe = probe or (lambda compiler: _probe_compiler(compiler, runner))
    # Native host, not interpreter: prefer Hostarm64 MSVC on
    # Windows ARM64 even under an emulated x64 Python.
    host_arch = _host_architecture() or "x64"
    for name in ("clang++", "g++", "c++", "cl"):
        located = which(name)
        if located and probe(located):
            return located, {}
    if system != "Windows":
        return None, {}
    for vswhere in vswhere_candidates(env):
        if not vswhere.is_file():
            continue
        try:
            result = runner(
                [
                    str(vswhere),
                    "-latest",
                    "-products",
                    "*",
                    "-requires",
                    "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                    "-property",
                    "installationPath",
                ],
                capture_output=True,
                text=True,
                timeout=60,
            )
        except (OSError, subprocess.TimeoutExpired):
            continue
        install = parse_vswhere_output(result.stdout) if result.returncode == 0 else None
        if install:
            found = _msvc_from_install(install, env, runner, host_arch)
            if found:
                return found
    for root in (
        env.get("ProgramFiles"),
        env.get("ProgramFiles(x86)"),
        str(Path(env.get("LOCALAPPDATA", "")) / "Programs") if env.get("LOCALAPPDATA") else None,
    ):
        if not root:
            continue
        clang = Path(root) / "LLVM" / "bin" / "clang++.exe"
        if clang.is_file() and probe(str(clang)):
            return str(clang), {}
    for install in known_vs_roots(env):
        if install.is_dir():
            found = _msvc_from_install(install, env, runner, host_arch)
            if found:
                return found
    return None, {}


def compiler_hint(system=None):
    system = platform.system() if system is None else system
    if system == "Windows":
        return (
            "Source builds need a C++17 compiler: install Visual Studio "
            "Build Tools with the 'Desktop development with C++' workload "
            "(or LLVM clang), so Atlas can build the helpers from tools/."
        )
    if system == "Darwin":
        return (
            "Source builds need a C++17 compiler (Xcode Command Line "
            "Tools) so Atlas can build the helpers from tools/."
        )
    return (
        "Source builds need a C++17 compiler (clang++ or g++) so Atlas "
        "can build the helpers from tools/."
    )



PYTHON_SOURCES = ("automatic", "configured", "bundled", "private", "system")
PYTHON_ENV_STAMP_NAME = ".atlas-python-env.json"
PYTHON_PACKAGE_NAMES = ("numpy", "shapely", "Pillow")

# Failure classification for the venv/pip bootstrap steps. Only
# failures attributable to the selected base become
# python_base_unusable (the caller may retry with a private Python);
# network and local filesystem failures are real errors as they are.
_PIP_NETWORK_MARKERS = (
    "temporary failure in name resolution",
    "name or service not known",
    "nodename nor servname",
    "getaddrinfo failed",
    "network is unreachable",
    "connection refused",
    "connection reset",
    "connection aborted",
    "read timed out",
    "connecttimeout",
    "newconnectionerror",
    "failed to establish a new connection",
    "remote end closed connection",
)
_PIP_BASE_MARKERS = (
    "not a supported wheel",
    "no matching distribution found",
    "could not find a version that satisfies",
    "certificate_verify_failed",
    "certificate verify failed",
)
_VENV_LOCAL_MARKERS = (
    "no space left on device",
    "permission denied",
    "read-only file system",
    "disk quota exceeded",
)


def _validate_python_source(source):
    if source not in PYTHON_SOURCES:
        raise SetupError("Unknown Python source: " + str(source))
    return source


def _python_base_error(message, source, python=None):
    """Base failure: retryable code, except private is a real error."""
    if source == "private":
        return SetupError(message)
    return PythonBaseUnusable(message, source=source, python=python)


def _is_store_alias(python):
    return any(
        part.lower() == "windowsapps"
        for part in str(python).replace("\\", "/").split("/")
    )


def _expected_python_packages():
    return {
        name: CATALOG["python_packages"][name] for name in PYTHON_PACKAGE_NAMES
    }


def _requirements_lock_sha256(strict=False):
    try:
        return sha256_capped(BASE / "python-requirements.lock")
    except (OSError, ValueError):
        if strict:
            raise SetupError("The Python package lock is missing or unreadable.")
        return None


def _python_probe_environment():
    env = {
        "PYTHONDONTWRITEBYTECODE": "1",
        "PYTHONNOUSERSITE": "1",
        "PYTHONUTF8": "1",
        "PYTHONIOENCODING": "utf-8",
        "LANG": "C",
        "LC_ALL": "C",
    }
    if os.name == "nt":
        system_root = os.environ.get("SystemRoot", r"C:\Windows")
        env.update(
            PATH=system_root + r"\System32;" + system_root,
            SystemRoot=system_root,
            WINDIR=system_root,
            PATHEXT=".EXE;.CMD;.BAT;.COM",
        )
        names = ("TEMP", "TMP", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "ProgramData")
    else:
        env["PATH"] = "/usr/bin:/bin:/usr/sbin:/sbin"
        names = ("HOME", "TMPDIR", "USER", "LOGNAME")
    for name in names:
        value = os.environ.get(name)
        if value and (name in ("USER", "LOGNAME") or os.path.isabs(value)):
            env[name] = value
    return env


def check_python_base(python, source="automatic"):
    """Revalidate the selected base interpreter; return its identity.

    The base must be CPython 3.10-3.13, 64-bit, on a supported
    architecture, with venv, ensurepip, ssl, hashlib, tarfile and
    zipfile importable. The Microsoft Store alias is rejected by
    path, without running it. Failures are python_base_unusable
    (a plain SetupError for a private base) and never instruct the
    user to install or select Python manually.
    """
    _validate_python_source(source)
    if _is_store_alias(python):
        raise _python_base_error(
            "The selected Python is the Microsoft Store app-execution "
            "alias and cannot run Atlas imports.",
            source,
            python,
        )
    probe = (
        "import ensurepip,hashlib,json,platform,ssl,struct,sys,sysconfig,"
        "tarfile,venv,zipfile;"
        "hashlib.sha256(b'atlas').hexdigest();tarfile.data_filter;"
        "print(json.dumps({"
        "'implementation':platform.python_implementation(),"
        "'version':list(sys.version_info[:3]),"
        "'bits':struct.calcsize('P')*8,"
        "'machine':platform.machine(),"
        "'platform':sysconfig.get_platform(),'libc':list(platform.libc_ver()),'mac':platform.mac_ver()[0],"
        "'executable':sys.executable,"
        "'openssl':ssl.OPENSSL_VERSION,"
        "'ensurepip':ensurepip.version(),"
        "'venv':venv.EnvBuilder.__name__,"
        "'tarfile':tarfile.TarFile.__name__,"
        "'zipfile':zipfile.ZipFile.__name__}))"
    )
    try:
        kwargs = {}
        if os.name == "nt":
            kwargs["creationflags"] = subprocess.CREATE_NO_WINDOW
        result = run_child(
            [str(python), "-I", "-B", "-c", probe],
            capture_output=True,
            text=True,
            timeout=30,
            env=_python_probe_environment(),
            **kwargs,
        )
    except (OSError, subprocess.TimeoutExpired):
        raise _python_base_error(
            f"The selected Python could not be started: {python}", source, python
        )
    if result.returncode != 0:
        detail = (result.stderr or "").strip().splitlines()
        detail = detail[-1].strip() if detail else ""
        missing = re.search(r"No module named '([^']+)'", detail)
        if missing:
            message = (
                "The selected Python is incomplete: missing "
                + missing.group(1)
                + "."
            )
        else:
            message = (
                "The selected Python is incomplete and cannot create "
                "an Atlas environment."
            )
            if detail:
                message += " (" + detail[:300] + ")"
        raise _python_base_error(message, source, python)
    try:
        info = json.loads(result.stdout.strip().splitlines()[-1])
        implementation = str(info["implementation"])
        version = tuple(int(part) for part in info["version"][:3])
        bits = int(info["bits"])
        machine = str(info["machine"])
        platform_name = str(info.get("platform") or "")
        executable = str(info["executable"])
    except (ValueError, KeyError, TypeError, IndexError):
        raise _python_base_error(
            f"The selected Python could not be identified: {python}",
            source,
            python,
        )
    if _is_store_alias(executable):
        raise _python_base_error(
            "The selected Python is the Microsoft Store app-execution "
            "alias and cannot run Atlas imports.",
            source,
            python,
        )
    version_text = ".".join(str(part) for part in version)
    architecture = _normalize_architecture(machine, platform_name)
    if implementation != "CPython":
        raise _python_base_error(
            f"Atlas needs CPython 3.10-3.13; the selected Python is "
            f"{implementation} {version_text}.",
            source,
            python,
        )
    if version[:2] < (3, 10) or version[:2] > (3, 13) or bits != 64:
        raise _python_base_error(
            f"Atlas needs 64-bit CPython 3.10-3.13; the selected Python "
            f"is {version_text} {bits}-bit ({platform_name or machine}).",
            source,
            python,
        )
    # Pinned wheels need a modern glibc/macOS; classify early with
    # the platform named instead of a generic pip failure later.
    libc_name, libc_version = (info.get("libc") or ["", ""])[:2]
    if libc_name == "glibc" and libc_version:
        try:
            glibc = tuple(int(part) for part in str(libc_version).split(".")[:2])
        except ValueError:
            glibc = ()
        if glibc and glibc < (2, 28):
            raise _python_base_error(
                f"The selected Python needs glibc 2.28 or newer for the "
                f"pinned packages; this system has glibc {libc_version}.",
                source,
                python,
            )
    mac_version = str(info.get("mac") or "")
    if mac_version:
        try:
            mac = tuple(int(part) for part in mac_version.split(".")[:2])
        except ValueError:
            mac = ()
        if mac and mac < (10, 13):
            raise _python_base_error(
                f"The selected Python needs macOS 10.13 or newer for the "
                f"pinned packages; this system has macOS {mac_version}.",
                source,
                python,
            )
    if architecture is None:
        raise _python_base_error(
            f"The selected Python architecture is unsupported: "
            f"{platform_name or machine} ({machine}).",
            source,
            python,
        )
    return {
        "executable": str(python),
        "sys_executable": executable,
        "version": version_text,
        "version_info": version,
        "architecture": architecture,
        "machine": machine,
        "platform": platform_name,
        "bits": bits,
        "implementation": implementation,
        "source": source,
    }


def _python_path_key(value):
    return os.path.normcase(os.path.abspath(os.path.expanduser(str(value))))


def _python_env_stamp(base_info, source, lock_sha256):
    return {
        "format": "atlas-python-env/1",
        "base_executable": os.path.abspath(
            os.path.expanduser(str(base_info["executable"]))
        ),
        "base_version": base_info["version"],
        "architecture": base_info["architecture"],
        "source": source,
        "requirements_lock_sha256": lock_sha256,
        "packages": _expected_python_packages(),
    }


def _write_python_env_stamp(venv, stamp):
    venv = Path(venv)
    target = venv / PYTHON_ENV_STAMP_NAME
    temporary = venv / (PYTHON_ENV_STAMP_NAME + ".tmp")
    temporary.write_text(json.dumps(stamp, indent=2) + "\n", encoding="utf-8")
    temporary.replace(target)


def _read_python_env_stamp(venv):
    try:
        stamp = read_json_capped(Path(venv) / PYTHON_ENV_STAMP_NAME)
    except (OSError, ValueError):
        return None
    return stamp if isinstance(stamp, dict) else None


def _python_env_stamp_matches(stamp, selected, lock_sha256, base_info=None):
    """Reuse only a venv stamped for this base and package lock.

    ``base_info`` is None when the base itself no longer validates;
    a ready venv may still be reused then, matched on the selected
    executable and lock. Source is recorded in the stamp but is not
    part of the match: the same base reached another way is the
    same environment.
    """
    if not stamp or not lock_sha256:
        return False
    if stamp.get("requirements_lock_sha256") != lock_sha256:
        return False
    if stamp.get("packages") != _expected_python_packages():
        return False
    recorded = stamp.get("base_executable")
    if not recorded or _python_path_key(recorded) != _python_path_key(selected):
        return False
    if stamp.get("architecture") not in ("x64", "arm64"):
        return False
    try:
        version = tuple(
            int(part) for part in str(stamp.get("base_version", "")).split(".")[:2]
        )
    except ValueError:
        return False
    if len(version) != 2 or version < (3, 10) or version > (3, 13):
        return False
    if base_info is not None:
        if stamp.get("base_version") != base_info["version"]:
            return False
        if stamp.get("architecture") != base_info["architecture"]:
            return False
    return True


def _reusable_python_env(venv, executable, selected, base_info, source):
    lock_sha256 = _requirements_lock_sha256()
    stamp = _read_python_env_stamp(venv)
    if not _python_env_stamp_matches(stamp, selected, lock_sha256, base_info):
        return False
    if not executable.is_file() or not python_ready(executable):
        return False
    if stamp.get("source") != source:
        stamp = dict(stamp, source=source)
        try:
            _write_python_env_stamp(venv, stamp)
        except OSError:
            pass
    return True


def prepare_python(value, cache, permit_downloads, reporter, source="automatic"):
    """Return a Python with the pinned packages, building a venv if needed.

    ``value`` is the explicitly selected interpreter (a path or a
    name to look up); ``source`` records where the selection came
    from. With downloads disabled (including --check-only) a ready
    stamped venv or a ready selected Python is reused and nothing
    is downloaded or installed.
    """
    _validate_python_source(source)
    cache = Path(cache)
    if value and Path(value).expanduser().is_file():
        base = str(normalize_windows_path(Path(value).expanduser().absolute()))
    else:
        base = shutil.which(value) if value else sys.executable
    venv = cache / "python-env"
    executable = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
    if not base:
        base_error = _python_base_error(
            "The selected Python was not found.", source, value
        )
        if _reusable_python_env(venv, executable, value, None, source):
            return str(normalize_windows_path(executable.absolute()))
        if not permit_downloads:
            raise SetupError(
                "Python environment is not ready. "
                "Enable downloads or reconnect, then try again."
            )
        raise base_error
    base_info = None
    base_error = None
    try:
        base_info = check_python_base(base, source)
    except SetupError as error:
        base_error = error
    if base_error is not None:
        # A ready stamped venv still works even if its base has
        # since become incomplete; otherwise the base failure is
        # reported for a private retry when downloads are allowed.
        if _reusable_python_env(venv, executable, base, None, source):
            return str(normalize_windows_path(executable.absolute()))
        if not permit_downloads:
            raise SetupError(
                "Python environment is not ready. "
                "Enable downloads or reconnect, then try again."
            )
        raise base_error
    # Always the pinned venv when downloads are permitted: a system
    # Python that happens to have the packages still carries
    # site-packages beyond the probed versions. Offline reuse of a
    # ready selected Python stays below.
    if _reusable_python_env(venv, executable, base, base_info, source):
        return str(normalize_windows_path(executable.absolute()))
    if python_ready(base) and not permit_downloads:
        return base
    if not permit_downloads:
        raise SetupError(
            "Python environment is not ready. "
            "Enable downloads or reconnect, then try again."
        )
    lock_sha256 = _requirements_lock_sha256(strict=True)
    python_started = time.monotonic()
    reporter.emit("python", "Preparing Python Environment")
    # Build beside the existing environment and swap only after pip, the
    # import check and the stamp succeed, so a failed setup keeps any
    # working environment.
    staging = cache / "python-env.installing"
    if staging.exists():
        shutil.rmtree(staging)
    staging_executable = staging / (
        "Scripts/python.exe" if os.name == "nt" else "bin/python"
    )
    requirements = BASE / "python-requirements.lock"
    try:
        try:
            run(
                [base, "-m", "venv", "--clear", str(staging)],
                reporter,
                cache / "logs/python-venv.log",
            )
        except Cancelled:
            raise
        except SetupError as error:
            if any(
                marker in str(error).lower() for marker in _VENV_LOCAL_MARKERS
            ):
                raise
            raise _python_base_error(
                "The selected Python could not create an environment. Log: "
                + str(cache / "logs/python-venv.log"),
                source,
                base,
            ) from error
        try:
            run(
                [str(staging_executable), "-m", "pip", "--version"],
                reporter,
                cache / "logs/python-pip.log",
            )
        except Cancelled:
            raise
        except SetupError as error:
            raise _python_base_error(
                "The selected Python environment has no working pip. Log: "
                + str(cache / "logs/python-pip.log"),
                source,
                base,
            ) from error
        try:
            run(
                [
                    str(staging_executable),
                    "-m",
                    "pip",
                    "--isolated",
                    "install",
                    "--disable-pip-version-check",
                    "--index-url",
                    "https://pypi.org/simple",
                    "--require-hashes",
                    "--only-binary=:all:",
                    "--no-deps",
                    "-r",
                    str(requirements),
                ],
                reporter,
                cache / "logs/python-packages.log",
            )
        except Cancelled:
            raise
        except SetupError as error:
            detail = str(error).lower()
            if any(marker in detail for marker in _PIP_NETWORK_MARKERS):
                raise SetupError(
                    "Downloading Python packages failed. "
                    "Reconnect, then try again. Log: "
                    + str(cache / "logs/python-packages.log")
                ) from error
            if any(marker in detail for marker in _PIP_BASE_MARKERS):
                raise _python_base_error(
                    "The selected Python cannot use the pinned Python "
                    "packages. Log: "
                    + str(cache / "logs/python-packages.log"),
                    source,
                    base,
                ) from error
            raise
        if not python_ready(staging_executable):
            raise _python_base_error(
                "The installed Python environment failed its import check.",
                source,
                base,
            )
        _write_python_env_stamp(
            staging, _python_env_stamp(base_info, source, lock_sha256)
        )
        swap_directory(staging, venv)
    except BaseException:
        if staging.exists():
            shutil.rmtree(staging, ignore_errors=True)
        raise
    reporter.emit(
        "python",
        "Finished Preparing the Python Environment in "
        + format_duration(time.monotonic() - python_started),
    )
    return str(normalize_windows_path(executable.absolute()))

def _pinned_terrain_source_current(resource_root):
    """Whether local TerrainProbe source matches the pinned helper.

    Returns None when the manifest or sources are unavailable (packaged
    layout, tests), True/False when the comparison can be made. The CI
    release path already refuses a mismatch; source builds must not
    silently download or reuse a helper built from older source.
    """
    manifest_path = BASE / "build-tools.json"
    if not manifest_path.is_file():
        return None
    try:
        manifest = read_json_capped(manifest_path)
        expected = manifest["source_sha256"]
    except (ValueError, KeyError, TypeError):
        return None
    for relative, digest in expected.items():
        path = Path(resource_root) / relative
        if not path.is_file():
            return None
        if sha256_capped(path) != digest:
            return False
    return True


def ensure_schema_probe(resource_root, explicit=None):
    """Return the prebuilt SchemaProbe.dll; never compile during import.

    Packaged releases ship schema-probe/; source checkouts publish
    importer/SchemaProbe into importer/SchemaProbe/published/ using
    Mono.Cecil from the AssetStudio tools. Every candidate is
    stale-checked against the authored source when the source is
    present, exactly like TerrainProbe: a packaged or explicit helper
    left in a checkout across a pull must not keep serving evidence
    in an older format (console commands without allowed values)
    while the importer around it has moved on. Packaged releases ship
    the helper without its source, stamped with its source digest,
    so it stays trusted there without a rebuild.
    """
    resource_root = normalize_windows_path(resource_root)
    schema_sources = helper_source_files(resource_root / "importer/SchemaProbe")
    candidates = []
    if explicit:
        candidates.append(normalize_windows_path(normalize_windows_path(explicit).expanduser().resolve()))
    candidates.append(resource_root / "schema-probe/SchemaProbe.dll")
    candidates.append(
        resource_root / "importer/SchemaProbe/published/SchemaProbe.dll"
    )
    for schema in dict.fromkeys(candidates):
        if schema.is_file() and not helper_stale(
            [schema], schema_sources, stamp_dir=schema.parent
        ):
            return normalize_windows_path(schema)
    # Import never compiles. Packaged releases ship SchemaProbe
    # prebuilt; source checkouts publish it explicitly with the
    # republish script after pulling helper source changes.
    stale = any(schema.is_file() for schema in candidates)
    raise SetupError(
        (
            "SchemaProbe.dll is older than its source. "
            if stale
            else "Missing prebuilt SchemaProbe.dll. "
        )
        + "Atlas does not compile helpers during import. Packaged "
        "releases include SchemaProbe prebuilt, so reinstall Atlas; "
        "in a source checkout run: "
        + ("py -3 distribution/republish_helpers.py" if os.name == "nt" else "python3 distribution/republish_helpers.py")
    )

def ensure_terrain_probe(resource_root, cache, download_tools, reporter, explicit=None):
    """Return the Subnautica TerrainProbe.dll, fetching it for source builds.

    Packaged releases ship terrain-probe/ (with below-zero/ beside it).
    Source checkouts have importer/TerrainProbe/ but no published helper, so
    download the pinned, checksum-verified build-tools archive (the same one
    CI packages) into the tools cache, inside the chosen data directory.
    The app always passes the packaged path explicitly; in a source checkout
    that path does not exist, which must fall through to the download rather
    than reporting no helper.
    """
    resource_root = normalize_windows_path(resource_root)
    cache = normalize_windows_path(cache)
    packaged = resource_root / "terrain-probe/TerrainProbe.dll"
    source_dir = resource_root / "importer/TerrainProbe"
    published = source_dir / "published/TerrainProbe.dll"
    cached = cache / "terrain-probe/TerrainProbe.dll"
    candidates = []
    if explicit:
        candidates.append(normalize_windows_path(normalize_windows_path(explicit).expanduser().resolve()))
    candidates.extend([packaged, cached, published])
    sources = helper_source_files(source_dir)
    stale = False
    seen = set()
    for terrain in candidates:
        if terrain in seen:
            continue
        seen.add(terrain)
        complete = terrain.is_file() and (
            terrain.parent / "below-zero/TerrainProbe.dll"
        ).is_file()
        if not complete:
            continue
        if sources and helper_stale(
            [terrain.parent / name for name in TERRAIN_PROBE_FILES],
            sources,
            stamp_dir=terrain.parent,
        ):
            stale = True
            continue
        return normalize_windows_path(terrain)
    if resource_root.name == "atlas-distribution":
        # Packaged releases ship TerrainProbe prebuilt. Missing or
        # stale means a broken install: error clearly instead of
        # downloading or compiling a replacement during import.
        raise SetupError(
            (
                "TerrainProbe.dll is older than its source. "
                if stale
                else "Missing prebuilt TerrainProbe.dll. "
            )
            + "Atlas does not compile helpers during import. "
            "Reinstall Atlas from a complete packaged release."
        )
    if not (source_dir / "TerrainProbe.csproj").is_file():
        for terrain in candidates:
            if terrain.is_file():
                return normalize_windows_path(terrain)
        return None
    pinned_current = _pinned_terrain_source_current(resource_root)
    if pinned_current is False:
        raise SetupError(
            "TerrainProbe source in this checkout differs from the pinned "
            "helper, so the published/downloaded helper would be stale. "
            "Run distribution/republish_terrain_probe.py to rebuild both "
            "variants from the installed games."
        )
    if not download_tools:
        raise SetupError(
            (
                "TerrainProbe.dll is older than its source. Enable verified "
                "tool downloads so "
                "Atlas can fetch the pinned helper, or run "
                "distribution/republish_terrain_probe.py."
            )
            if stale
            else "TerrainProbe.dll is missing from this source checkout. Enable "
            "verified tool downloads so Atlas can fetch the pinned "
            "TerrainProbe helper (Subnautica and Below Zero variants), or "
            "publish importer/TerrainProbe into importer/TerrainProbe/published/."
        )
    manifest = read_json_capped(BASE / "build-tools.json")
    entry = dict(
        url=(
            "https://github.com/"
            + manifest["repository"]
            + "/releases/download/"
            + manifest["tag"]
            + "/"
            + manifest["asset"]
        ),
        filename=manifest["asset"],
        sha256=manifest["sha256"],
    )
    terrain_started = time.monotonic()
    reporter.emit("tools", "Downloading TerrainProbe Helper")
    try:
        archive = download(entry, Path(cache) / "downloads", reporter)
    except SetupError as error:
        raise SetupError(
            "Downloading the TerrainProbe helper failed: " + str(error)
        ) from error
    staging = cached.parent.with_name("terrain-probe.installing")
    shutil.rmtree(staging, ignore_errors=True)
    try:
        with zipfile.ZipFile(archive) as bundle:
            names = {n for n in bundle.namelist() if not n.endswith("/")}
            if names != TERRAIN_PROBE_FILES:
                raise SetupError(
                    "Unexpected contents in the TerrainProbe helper archive."
                )
        unpack(archive, staging, reporter)
        for relative in TERRAIN_PROBE_FILES:
            if not (staging / relative).is_file():
                raise SetupError(
                    "TerrainProbe helper archive is missing " + relative
                )
        cached.parent.mkdir(parents=True, exist_ok=True)
        for relative in TERRAIN_PROBE_FILES:
            target = cached.parent / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            (staging / relative).replace(target)
    finally:
        shutil.rmtree(staging, ignore_errors=True)
    if not cached.is_file() or not (
        cached.parent / "below-zero/TerrainProbe.dll"
    ).is_file():
        raise SetupError("Installing the TerrainProbe helper failed.")
    write_helper_stamp(cached.parent, sources)
    reporter.emit(
        "tools",
        "Finished Installing TerrainProbe Helper in "
        + format_duration(time.monotonic() - terrain_started),
    )
    return normalize_windows_path(cached)


SETUP_LOCK_STALE_SECONDS = 180


def _acquire_setup_lock(cache, reporter, timeout=600, stale_after=None):
    """Take the tools-cache lock, breaking it only when provably stale.

    The owner records its pid/host and heartbeats the owner file; a
    crashed setup therefore blocks others for at most stale_after
    seconds instead of the full wait plus a manual delete.
    """
    stale_after = SETUP_LOCK_STALE_SECONDS if stale_after is None else stale_after
    lock = Path(cache) / ".setup-lock"
    deadline = time.monotonic() + timeout
    while True:
        try:
            lock.mkdir()
            break
        except FileExistsError:
            reporter.check()
            owner = lock / "owner.json"
            try:
                heartbeat_age = time.time() - owner.stat().st_mtime
            except OSError:
                heartbeat_age = None
            if heartbeat_age is not None and heartbeat_age > stale_after:
                reporter.emit(
                    "tools",
                    "Removing an Out-of-Date Tool-Setup Lock (no heartbeat for "
                    + format_duration(heartbeat_age)
                    + ")",
                )
                shutil.rmtree(lock, ignore_errors=True)
                continue
            if time.monotonic() > deadline:
                raise SetupError(
                    "Another Atlas setup is using the tools cache. "
                    "Wait for it to finish, or remove " + str(lock) + " if stale."
                )
            time.sleep(0.5)
    owner = lock / "owner.json"
    owner.write_text(
        json.dumps(
            {
                "pid": os.getpid(),
                "host": platform.node(),
                "started": time.time(),
            }
        )
        + "\n",
        encoding="utf-8",
    )
    stop = threading.Event()

    def heartbeat():
        while not stop.wait(30):
            try:
                owner.touch()
            except OSError:
                return

    thread = threading.Thread(target=heartbeat, daemon=True)
    thread.start()
    return lock, stop


def prepare(args, reporter):
    if getattr(args, "check_only", False):
        # Check-only never downloads or installs packages, however
        # the caller set the download flag.
        args.download_tools = False
    cache = normalize_windows_path(normalize_windows_path(args.tools_dir).expanduser().resolve())
    cache.mkdir(parents=True, exist_ok=True)
    # Two Atlas instances must not race the same tools cache.
    lock, stop_heartbeat = _acquire_setup_lock(cache, reporter)
    try:
        result = _prepare_locked(args, reporter, cache)
        reporter.emit(
            "tools",
            "Finished Tool Setup in " + format_duration(reporter.elapsed()),
        )
        return result
    finally:
        stop_heartbeat.set()
        shutil.rmtree(lock, ignore_errors=True)


def _pe_info(path):
    """(architecture, COR flags or None) for a PE file, else None."""
    try:
        data = Path(path).read_bytes()[:1024 * 1024]
    except OSError:
        return None
    if len(data) < 0x40 or data[:2] != b"MZ":
        return None
    pe = int.from_bytes(data[0x3C:0x40], "little")
    if pe + 24 > len(data) or data[pe : pe + 4] != b"PE\0\0":
        return None
    machine = int.from_bytes(data[pe + 4 : pe + 6], "little")
    architecture = {0x8664: "x64", 0xAA64: "arm64", 0x14C: "x86"}.get(machine)
    if architecture is None:
        return None
    optional = pe + 24
    magic = int.from_bytes(data[optional : optional + 2], "little")
    directories = optional + (112 if magic == 0x20B else 96)
    cor = None
    if directories + 15 * 8 + 8 <= len(data):
        rva = int.from_bytes(
            data[directories + 14 * 8 : directories + 14 * 8 + 4], "little"
        )
        sections = optional + int.from_bytes(data[pe + 20 : pe + 22], "little")
        count = int.from_bytes(data[pe + 6 : pe + 8], "little")
        for index in range(count):
            section = sections + index * 40
            if section + 40 > len(data):
                break
            virtual_size = int.from_bytes(data[section + 8 : section + 12], "little")
            virtual_address = int.from_bytes(
                data[section + 12 : section + 16], "little"
            )
            raw = int.from_bytes(data[section + 20 : section + 24], "little")
            if virtual_address <= rva < virtual_address + max(virtual_size, 1):
                offset = raw + (rva - virtual_address)
                if offset + 20 <= len(data):
                    cor = int.from_bytes(data[offset + 16 : offset + 20], "little")
                break
    return architecture, cor


def executable_architecture(path):
    pe = _pe_info(path)
    if pe:
        return pe[0]
    try:
        data = Path(path).read_bytes()[:64]
    except OSError:
        return None
    if data[:4] == b"\x7fELF" and len(data) >= 20:
        endian = "little" if data[5] == 1 else "big"
        machine = int.from_bytes(data[18:20], endian)
        return {62: "x64", 183: "arm64"}.get(machine)
    if len(data) >= 8:
        magic = data[:4]
        cpu = int.from_bytes(
            data[4:8], "little" if magic in (b"\xcf\xfa\xed\xfe", b"\xce\xfa\xed\xfe") else "big"
        )
        return {0x01000007: "x64", 0x0100000C: "arm64"}.get(cpu)
    return None


def parse_dotnet_info(text):
    architecture = None
    rid_value = None
    for line in (text or "").splitlines():
        key, separator, value = line.partition(":")
        if not separator:
            continue
        key = key.strip().lower()
        value = value.strip().lower()
        if key == "architecture":
            architecture = _normalize_architecture(value)
        elif key == "rid":
            rid_value = value
            if architecture is None:
                architecture = _normalize_architecture(value.rsplit("-", 1)[-1])
    return architecture, rid_value


def dotnet_candidates():
    candidates = []
    name = "dotnet.exe" if os.name == "nt" else "dotnet"
    for folder in os.environ.get("PATH", "").split(os.pathsep):
        if folder:
            candidates.append(Path(folder) / name)
    if os.name == "nt":
        for root in (
            os.environ.get("ProgramFiles"),
            os.environ.get("ProgramFiles(x86)"),
            os.environ.get("LOCALAPPDATA"),
            os.environ.get("USERPROFILE"),
        ):
            if root:
                candidates.extend(
                    [Path(root) / "dotnet" / name, Path(root) / ".dotnet" / name]
                )
                if root == os.environ.get("LOCALAPPDATA"):
                    candidates.append(Path(root) / "Microsoft/dotnet" / name)
    else:
        candidates.extend(
            [
                Path("/usr/local/share/dotnet/dotnet"),
                Path("/usr/share/dotnet/dotnet"),
                Path("/opt/homebrew/share/dotnet/dotnet"),
                Path.home() / ".dotnet/dotnet",
            ]
        )
    found = []
    seen = set()
    for candidate in candidates:
        candidate = normalize_windows_path(candidate)
        if not candidate.is_file():
            continue
        key = str(candidate.resolve()).lower() if os.name == "nt" else str(candidate.resolve())
        if key not in seen:
            seen.add(key)
            found.append(str(normalize_windows_path(candidate.resolve())))
    return found


def dotnet_probe(dotnet, reporter, cache):
    architecture = executable_architecture(dotnet)
    rid_value = None
    try:
        info = run(
            [dotnet, "--info"],
            reporter,
            Path(cache) / "logs/dotnet-info.log",
            environment(dotnet),
        )
        info_architecture, rid_value = parse_dotnet_info(info)
        architecture = info_architecture or architecture
    except (SetupError, OSError):
        pass
    return {
        "path": str(normalize_windows_path(dotnet)),
        "architecture": architecture,
        "rid": rid_value,
        "majors": dotnet_runtime_majors(dotnet, reporter, cache),
    }


def validate_helper_architecture(path, expected_architecture, label):
    info = _pe_info(path)
    if info is None:
        architecture = executable_architecture(path)
        if architecture and architecture != expected_architecture:
            raise SetupError(
                f"{label} architecture is {architecture}, expected "
                f"{expected_architecture}: {path}"
            )
        return
    architecture, cor_flags = info
    # IL-only managed assemblies load under either host architecture;
    # a native or mixed-mode image must match the selected dotnet.
    if cor_flags is not None and cor_flags & 1:
        return
    if architecture != expected_architecture:
        raise SetupError(
            f"{label} architecture is {architecture}, expected "
            f"{expected_architecture}: {path}"
        )


def dotnet_runtime_majors(dotnet, reporter, cache):
    """Installed Microsoft.NETCore.App major versions, [] if unusable."""
    try:
        runtimes = run(
            [dotnet, "--list-runtimes"],
            reporter,
            Path(cache) / "logs/dotnet-runtime.log",
            environment(dotnet),
        )
    except (SetupError, OSError):
        return []
    majors = []
    for line in runtimes.splitlines():
        if line.startswith("Microsoft.NETCore.App "):
            try:
                majors.append(int(line.split()[1].split(".")[0]))
            except (ValueError, IndexError):
                pass
    return majors


def _find_assetstudio(root):
    """Exact AssetStudio layout: direct, or one unambiguous nested copy.

    A first-rglob match can pick a stale nested copy; multiple
    candidates at the shallowest depth fail loud instead.
    """
    root = Path(root)
    direct = root / "AssetStudioModCLI.dll"
    if direct.is_file():
        return direct
    candidates = sorted(root.rglob("AssetStudioModCLI.dll"))
    if not candidates:
        return None
    shallowest = min(len(path.relative_to(root).parts) for path in candidates)
    shallow = [
        path for path in candidates if len(path.relative_to(root).parts) == shallowest
    ]
    if len(shallow) != 1:
        raise SetupError(
            "Multiple AssetStudio copies found; select the exact portable CLI folder."
        )
    return shallow[0]


def _prepare_locked(args, reporter, cache):
    host = rid()
    reporter.emit("tools", "Checking Local Extraction Tools")
    # An explicitly provided dotnet is the user's choice and must work;
    # a discovered system dotnet that is too old falls back to the
    # app-private pinned runtime instead of being a hard error.
    explicit_dotnet = command_path(args.dotnet, "dotnet") if args.dotnet else None
    expected_architecture = host.rsplit("-", 1)[-1]
    dotnet_dir = cache / ("dotnet-" + CATALOG["dotnet"]["version"] + "-" + host)
    legacy_dotnet_dir = cache / ("dotnet-" + CATALOG["dotnet"]["version"])
    local_dotnet = dotnet_dir / ("dotnet.exe" if os.name == "nt" else "dotnet")
    legacy_local_dotnet = legacy_dotnet_dir / local_dotnet.name
    dotnet = None
    dotnet_architecture = None
    rejected = []
    if explicit_dotnet:
        probe = dotnet_probe(explicit_dotnet, reporter, cache)
        if probe["architecture"] != expected_architecture:
            raise SetupError(
                "The provided dotnet architecture is "
                + (probe["architecture"] or "unknown")
                + f", expected {expected_architecture} for {host}: "
                + explicit_dotnet
            )
        if not any(v >= 8 for v in probe["majors"]):
            raise SetupError(
                "The provided dotnet host has no .NET 8+ runtime: "
                + explicit_dotnet
            )
        dotnet = explicit_dotnet
        dotnet_architecture = probe["architecture"]
    else:
        candidates = dotnet_candidates()
        for cached in (local_dotnet, legacy_local_dotnet):
            if cached.is_file():
                candidates.append(str(normalize_windows_path(cached.resolve())))
        for candidate in dict.fromkeys(candidates):
            probe = dotnet_probe(candidate, reporter, cache)
            if probe["architecture"] != expected_architecture:
                rejected.append(
                    f"{candidate} ({probe['architecture'] or 'unknown'} architecture)"
                )
                continue
            if not any(v >= 8 for v in probe["majors"]):
                rejected.append(f"{candidate} (older than .NET 8)")
                continue
            dotnet = candidate
            dotnet_architecture = probe["architecture"]
            break
    if dotnet is None:
        if not args.download_tools:
            raise SetupError(
                f"A .NET 8+ {expected_architecture} runtime is needed for {host}"
                + (". Found: " + "; ".join(rejected) if rejected else "")
                + ". Enable downloads for an app-private runtime."
            )
        if rejected:
            reporter.emit(
                "tools",
                "No matching system dotnet; using the app-private pinned runtime",
            )
        dotnet = str(
            normalize_windows_path(
                install_archive(
                    CATALOG["dotnet"]["runtimes"][host],
                    cache,
                    dotnet_dir,
                    reporter,
                    local_dotnet.name,
                )
            )
        )
        probe = dotnet_probe(dotnet, reporter, cache)
        if probe["architecture"] != expected_architecture or not any(
            v >= 8 for v in probe["majors"]
        ):
            raise SetupError(
                "The downloaded .NET runtime failed its architecture/version check."
            )
        dotnet_architecture = probe["architecture"]
    reporter.emit(
        "tools", f"Using .NET {dotnet_architecture} for {host}: {dotnet}"
    )
    asset = normalize_windows_path(normalize_windows_path(args.assetstudio).expanduser().resolve()) if args.assetstudio else None
    if asset and asset.is_dir():
        asset = _find_assetstudio(asset)
    target = cache / ("assetstudio-" + CATALOG["assetstudio"]["version"])
    if asset is None and target.exists():
        asset = _find_assetstudio(target)
    if asset is None or not asset.is_file():
        if not args.download_tools:
            raise SetupError(
                "AssetStudioModCLI.dll is missing. Select an extracted portable CLI folder, or enable verified tool downloads."
            )
        asset = install_archive(
            CATALOG["assetstudio"], cache, target, reporter, "AssetStudioModCLI.dll"
        )
    decoder = (
        asset.parent
        / "runtimes"
        / host
        / "native"
        / (
            "Texture2DDecoderNative.dll"
            if os.name == "nt"
            else "libTexture2DDecoderNative.dylib"
            if platform.system() == "Darwin"
            else "libTexture2DDecoderNative.so"
        )
    )
    if not decoder.is_file():
        raise SetupError(
            "AssetStudioModCLI is missing its native texture decoder for "
            + host
            + ". Select the complete portable CLI distribution, not just its DLL."
        )
    validate_helper_architecture(decoder, expected_architecture, "AssetStudio native decoder")
    validate_helper_architecture(asset, expected_architecture, "AssetStudio")
    run(
        [dotnet, str(asset), "--help"],
        reporter,
        cache / "logs/assetstudio-check.log",
        environment(dotnet),
    )
    python = prepare_python(
        args.python,
        cache,
        args.download_tools,
        reporter,
        source=getattr(args, "python_source", "automatic"),
    )
    resource_root = BASE.parent
    rasterizers = (
        normalize_windows_path(normalize_windows_path(args.rasterizers).expanduser().resolve())
        if args.rasterizers
        else resource_root / "bin"
    )
    suffix = ".exe" if os.name == "nt" else ""
    for name in RASTERIZER_NAMES:
        helper = rasterizers / (name + suffix)
        source = resource_root / "tools" / (name + ".cpp")
        if not helper_needs_build(helper, source):
            continue
        stale = helper.is_file()
        raise SetupError(
            ("Terrain helper is out of date: " if stale
             else "Missing packaged terrain helper: ")
            + str(helper)
            + ". Atlas does not compile helpers during import. Packaged "
            "releases include it prebuilt, so reinstall Atlas; in a "
            "source checkout run: "
            + ("py -3 distribution/republish_helpers.py" if os.name == "nt" else "python3 distribution/republish_helpers.py")
        )
    schema = ensure_schema_probe(resource_root, args.schema_probe)
    terrain = ensure_terrain_probe(
        resource_root,
        cache,
        args.download_tools,
        reporter,
        getattr(args, "terrain_probe", None),
    )
    validate_helper_architecture(schema, expected_architecture, "SchemaProbe")
    for dependency in ("Mono.Cecil.dll", "ICSharpCode.Decompiler.dll"):
        dependency_path = Path(schema).parent / dependency
        if dependency_path.is_file():
            validate_helper_architecture(
                dependency_path, expected_architecture, dependency
            )
    if terrain:
        validate_helper_architecture(terrain, expected_architecture, "TerrainProbe")
        below_zero = Path(terrain).parent / "below-zero/TerrainProbe.dll"
        if below_zero.is_file():
            validate_helper_architecture(
                below_zero, expected_architecture, "Below Zero TerrainProbe"
            )
    config = dict(
        terrain_probe=str(normalize_windows_path(terrain)) if terrain else None,
        assetstudio=str(normalize_windows_path(asset)),
        dotnet=str(normalize_windows_path(Path(dotnet).resolve())),
        python=str(normalize_windows_path(python)),
        rasterizers=str(normalize_windows_path(rasterizers)),
        schema_probe=str(normalize_windows_path(schema)),
        platform=host,
        dotnet_architecture=dotnet_architecture,
        dotnet_rid=host,
    )
    output = cache / "tool-config.json"
    temp = output.with_suffix(".tmp")
    temp.write_text(json.dumps(config, indent=2) + "\n", encoding="utf-8")
    temp.replace(output)
    return dict(event="ready", **config, config_path=str(normalize_windows_path(output)))


def parser():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--tools-dir", required=True)
    p.add_argument("--json", action="store_true")
    p.add_argument("--download-tools", action="store_true")
    p.add_argument(
        "--check-only",
        action="store_true",
        help="Check configured/cached tools without downloads or package installation",
    )
    p.add_argument("--assetstudio")
    p.add_argument("--dotnet")
    p.add_argument("--python", help="Selected Python interpreter")
    p.add_argument(
        "--python-source",
        choices=PYTHON_SOURCES,
        default="automatic",
        help="Where the selected Python came from",
    )
    p.add_argument("--rasterizers")
    p.add_argument("--schema-probe")
    p.add_argument("--terrain-probe")
    p.add_argument("--cancel-file")
    return p


def main():
    args = parser().parse_args()
    if args.check_only:
        args.download_tools = False
    reporter = Reporter(args.json, args.cancel_file)
    try:
        result = prepare(args, reporter)
        print(
            json.dumps(result)
            if args.json
            else "Tools ready: " + result["config_path"],
            flush=True,
        )
        return 0
    except (SetupError, OSError, ValueError, urllib.error.URLError) as error:
        result = dict(
            event="cancelled" if isinstance(error, Cancelled) else "error",
            stage="tools",
            message=str(error),
        )
        if isinstance(error, PythonBaseUnusable):
            # Retained on the structured event so the caller can
            # retry once with a private Python; the exit status
            # below is unchanged.
            result["code"] = error.code
        print(json.dumps(result) if args.json else str(error), flush=True)
        return 2 if isinstance(error, Cancelled) else 1


if __name__ == "__main__":
    raise SystemExit(main())
