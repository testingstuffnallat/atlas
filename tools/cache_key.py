"""Content fingerprints for retained import caches.

Every retained cache (section cache, export cache, model bundle cache,
parsed-prefab checkpoints, structure templates, rendered audio) keys on
the same recipe: the code that produces the data, the binaries that
produce it, and the actual inputs it reads.  Manual version strings are
not part of the recipe: a parser fix, a bundled-tool upgrade or a game
update must invalidate exactly the caches it can affect, without anyone
remembering to bump a constant.

Identities are relative (file names and paths below a known root), never
absolute paths, so moving an install or a tool directory does not
invalidate anything.  Large game inputs are identified by
name/size/mtime plus a sampled content hash (head, middle and tail
blocks; whole file when small), so a same-size rewrite inside the
filesystem's mtime granularity still invalidates.  Code, catalogs and
helper binaries are fully content-hashed.
Digests are memoised per process by stat identity, because several
stages fingerprint the same AssetStudio directory.
"""

import ast
import hashlib
import importlib.metadata
import json
import os
import platform
import re
import shutil
import sys
from pathlib import Path

# Third-party imports whose version can change produced bytes.  Anything
# else a tool imports is either stdlib (covered by the Python version)
# or a sibling module (covered by the code closure).
_PACKAGE_NAMES = {"PIL": "Pillow", "numpy": "numpy", "shapely": "shapely"}

_BINARY_SUFFIXES = {".dll", ".json", ".exe", ".dylib", ".so"}
_CODE_SUFFIXES = {".py", ".cpp", ".h", ".cs", ".json"}

_digest_memo = {}


def file_digest(path, use_memo=True):
    """SHA-256 of a file's bytes, or None when it cannot be read.

    Memoisation keys on size/mtime plus a sampled content hash:
    size/mtime alone cannot distinguish a same-size edit inside the
    filesystem's timestamp granularity (CI runners rewrite test
    fixtures within one tick), which served the stale digest and
    therefore the stale cache key.  The sampled hash is the same
    bounded identity stat_identity uses for large inputs; small
    files sample whole, so their memo simply never hits stale.
    Callers hashing small files whose exact contents matter (code)
    pass use_memo=False and always hash the bytes.
    """
    path = Path(path)
    memo_key = None
    if use_memo:
        try:
            stat = path.stat()
        except OSError:
            return None
        memo_key = (
            str(path),
            stat.st_size,
            stat.st_mtime_ns,
            sampled_digest(path, stat.st_size),
        )
        cached = _digest_memo.get(memo_key)
        if cached is not None:
            return cached
    digest = hashlib.sha256()
    try:
        with path.open("rb") as stream:
            for block in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(block)
    except OSError:
        return None
    value = digest.hexdigest()
    if memo_key is not None:
        _digest_memo[memo_key] = value
    return value


_SAMPLE_BYTES = 64 * 1024
_FULL_HASH_LIMIT = 1024 * 1024


def sampled_digest(path, size=None):
    """Content identity stronger than name/size/mtime, bounded reads.

    Small files hash whole.  Large files hash the size plus head,
    middle and tail blocks: a same-size, same-mtime rewrite of a game
    bundle changes at least one sampled block unless it was crafted
    to avoid all three, which no game update does.  Returns None when
    the file cannot be read, so unreadable inputs never share an
    identity with readable ones.
    """
    path = Path(path)
    try:
        if size is None:
            size = path.stat().st_size
        digest = hashlib.sha256()
        digest.update(str(size).encode())
        with path.open("rb") as stream:
            if size <= _FULL_HASH_LIMIT:
                for block in iter(lambda: stream.read(_SAMPLE_BYTES), b""):
                    digest.update(block)
            else:
                for offset in (0, size // 2 - _SAMPLE_BYTES // 2, size - _SAMPLE_BYTES):
                    stream.seek(offset)
                    digest.update(stream.read(_SAMPLE_BYTES))
        return digest.hexdigest()
    except OSError:
        return None


def stat_identity(path, label=None):
    """Relative identity of one input: label, size, mtime, sampled hash.

    Used for large game files where hashing every byte every import
    would cost more than the cache saves; the sampled hash still
    catches same-size rewrites that size/mtime alone would miss.  A
    missing input is an explicit marker, so it appearing later
    changes the fingerprint.
    """
    path = Path(path)
    try:
        stat = path.stat()
    except OSError:
        return [label or path.name, None, None, None]
    return [
        label or path.name,
        stat.st_size,
        stat.st_mtime_ns,
        sampled_digest(path, stat.st_size),
    ]


def tree_stat_identity(root, include=None):
    """Sorted stat identities for every file below ``root``.

    Labels are relative to ``root``.  ``include`` optionally filters by
    relative POSIX path.
    """
    root = Path(root)
    if not root.is_dir():
        return [[root.name, None, None, None]]
    result = []
    for path in sorted(root.rglob("*")):
        if not path.is_file() or path.is_symlink():
            continue
        relative = path.relative_to(root).as_posix()
        if include is not None and not include(relative):
            continue
        result.append(stat_identity(path, relative))
    return result


def cpu_budget(default=None):
    """Worker cap from the runner's global budget, if set.

    Two game lanes import concurrently; each job's pools cap at
    ATLAS_IMPORT_CPU_BUDGET (cores split across lanes) instead of
    every pool claiming os.cpu_count().  Unset/invalid keeps the
    caller's own default.
    """
    raw = os.environ.get("ATLAS_IMPORT_CPU_BUDGET", "")
    if raw.isdigit() and int(raw) > 0:
        return int(raw)
    return default


def capped_workers(wanted):
    budget = cpu_budget()
    return max(1, min(wanted, budget)) if budget else wanted


def payload_digest(payload):
    return hashlib.sha256(
        json.dumps(payload, sort_keys=True, default=str).encode()
    ).hexdigest()


_parse_memo = {}


def _imports_and_literals(path):
    """Local-module import names, third-party names and file literals."""
    path = Path(path)
    try:
        source = path.read_bytes()
    except OSError:
        return set(), set(), set()
    # Keyed by content, not stat: a same-size edit within the
    # filesystem's timestamp granularity must not serve a stale parse.
    memo_key = hashlib.sha256(source).hexdigest()
    if memo_key in _parse_memo:
        return _parse_memo[memo_key]
    try:
        tree = ast.parse(source.decode("utf-8-sig"))
    except (SyntaxError, UnicodeDecodeError):
        return set(), set(), set()
    imports, literals = set(), set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            imports.update(alias.name.split(".")[0] for alias in node.names)
        elif isinstance(node, ast.ImportFrom) and node.module:
            imports.add(node.module.split(".")[0])
        elif isinstance(node, ast.Constant) and isinstance(node.value, str):
            if Path(node.value).suffix in _CODE_SUFFIXES:
                literals.add(Path(node.value).name)
    result = (imports, literals, set())
    _parse_memo[memo_key] = result
    return result


def code_closure(entry_paths, search_dirs=None, exclude=()):
    """Transitive sibling-module closure of ``entry_paths``.

    Follows Python imports of modules that live beside the entries (or
    in ``search_dirs``), ``#include "..."`` in C++ sources, and string
    literals naming a sibling code file (tools spawned by name, native
    helpers compiled by name).  Returns ``(files, third_party)`` where
    files are Paths and third_party is the set of version-sensitive
    package import names found along the way.

    ``exclude`` names files hashed some other, narrower way by the
    caller (the importer entry module, hashed per method segment) or
    not run for this variant (a Below Zero helper on a Subnautica
    import, the FMOD renderer for a section that never renders audio):
    following them would pull their whole import/literal closure into
    sections they cannot affect.
    """
    excluded = {Path(name).name for name in exclude}
    entries = [Path(p) for p in entry_paths]
    dirs = [Path(d) for d in (search_dirs or [])]
    for entry in entries:
        if entry.parent not in dirs:
            dirs.append(entry.parent)

    def locate(name):
        for folder in dirs:
            candidate = folder / name
            if candidate.is_file():
                return candidate
        return None

    seen = {}
    third_party = set()
    pending = [entry for entry in entries if entry.name not in excluded]
    while pending:
        path = pending.pop()
        key = path.name
        if key in seen:
            continue
        seen[key] = path
        if path.suffix == ".py" and path.is_file():
            imports, literals, _ = _imports_and_literals(path)
            for name in imports:
                if name in _PACKAGE_NAMES:
                    third_party.add(name)
                sibling = locate(name + ".py")
                if (
                    sibling is not None
                    and sibling.name not in seen
                    and sibling.name not in excluded
                ):
                    pending.append(sibling)
            for literal in literals:
                sibling = locate(literal)
                if (
                    sibling is not None
                    and sibling.name not in seen
                    and sibling.name not in excluded
                ):
                    pending.append(sibling)
        elif path.suffix in (".cpp", ".h") and path.is_file():
            try:
                text = path.read_text(encoding="utf-8-sig", errors="ignore")
            except OSError:
                text = ""
            for include in re.findall(r'#include\s*"([^"]+)"', text):
                sibling = locate(Path(include).name)
                if (
                    sibling is not None
                    and sibling.name not in seen
                    and sibling.name not in excluded
                ):
                    pending.append(sibling)
    return [seen[name] for name in sorted(seen)], third_party


def code_digest(entry_paths, search_dirs=None, exclude=()):
    """Digest of the code closure of ``entry_paths`` plus runtimes.

    Missing entries are explicit markers: a tool appearing or
    disappearing changes the digest instead of silently matching.
    """
    files, third_party = code_closure(entry_paths, search_dirs, exclude)
    payload = {
        "files": [
            [path.name, file_digest(path, use_memo=False)] for path in files
        ],
        "runtime": runtime_identity(third_party),
    }
    return payload_digest(payload)


def binary_digest(path):
    """Digest of a helper binary and the libraries beside it.

    AssetStudio and the probes ship as a main DLL plus sibling DLLs and
    deps/runtimeconfig JSON; upgrading any of them can change output.
    Labels are file names only, so relocating the tool directory does
    not invalidate.  A missing binary is an explicit marker.
    """
    if path is None:
        return None
    path = Path(path)
    if path.is_dir():
        folder, main = path, None
    else:
        folder, main = path.parent, path
    if not folder.is_dir():
        return payload_digest([path.name, None])
    # Recursive: native/runtime libraries ship in subdirectories
    # (runtimes/<rid>/native/...), and upgrading one of those can
    # change output exactly like a sibling DLL. Labels stay
    # relative so relocating the tool does not invalidate.
    files = [
        item
        for item in sorted(folder.rglob("*"))
        if item.is_file()
        and not item.is_symlink()
        and (
            item.parent == folder
            or item.relative_to(folder).parts[0] == "runtimes"
        )
        and item.suffix.lower() in _BINARY_SUFFIXES
    ]
    if main is not None and main.is_file() and main not in files:
        files.append(main)
    if not files:
        return payload_digest([path.name, None])
    return payload_digest(
        [
            [
                item.relative_to(folder).as_posix()
                if item.is_relative_to(folder)
                else item.name,
                file_digest(item),
            ]
            for item in sorted(files)
        ]
    )


def dotnet_identity(value):
    """Identity of the dotnet muxer and installed shared runtimes.

    The muxer binary rarely changes across runtime updates, so the
    version directory names under ``shared/`` and ``host/fxr/`` are
    part of the identity.  No absolute path is recorded.
    """
    if not value:
        return None
    path = Path(str(value))
    if not path.is_file():
        found = shutil.which(str(value))
        if not found:
            return [path.name, None]
        path = Path(found)
    versions = []
    for relative in ("shared", "host/fxr"):
        base = path.parent / relative
        if base.is_dir():
            for framework in sorted(base.iterdir()):
                if framework.is_dir():
                    versions.extend(
                        f"{relative}/{framework.name}/{version.name}"
                        for version in sorted(framework.iterdir())
                        if version.is_dir()
                    )
    return [path.name, file_digest(path), versions]


def runtime_identity(third_party=()):
    """Python and version-sensitive package versions."""
    packages = {}
    for name in sorted(third_party):
        distribution = _PACKAGE_NAMES.get(name, name)
        try:
            packages[distribution] = importlib.metadata.version(distribution)
        except importlib.metadata.PackageNotFoundError:
            packages[distribution] = None
    return {
        "python": platform.python_version(),
        "implementation": sys.implementation.name,
        "packages": packages,
    }


def managed_identity(managed):
    """Stat identities of every Managed DLL, by file name.

    MonoBehaviour dumps and schema evidence depend on the whole
    assembly set (Unity/FMOD bindings included), not only
    Assembly-CSharp: a game update touching another DLL must not
    reuse dumps produced against the old one.
    """
    managed = Path(managed)
    if not managed.is_dir():
        return [[managed.name, None, None, None]]
    return [
        stat_identity(path, path.name)
        for path in sorted(managed.glob("*.dll"))
    ]


def function_digest(path, name):
    """Digest of one top-level function's source segment.

    For a single helper borrowed from a large module: keying the
    whole module would invalidate the cache on every unrelated edit
    to it, and keying nothing would serve stale results after the
    helper itself changes.
    """
    path = Path(path)
    try:
        source = path.read_text(encoding="utf-8-sig")
        tree = ast.parse(source)
    except (OSError, SyntaxError, UnicodeDecodeError):
        return None
    for node in tree.body:
        if isinstance(node, ast.FunctionDef) and node.name == name:
            return payload_digest(ast.get_source_segment(source, node) or name)
    return None
