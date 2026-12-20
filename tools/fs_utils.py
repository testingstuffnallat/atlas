"""Filesystem helpers safe under Windows junction paths.

Isolated addon build trees link shared work caches back to the main
build with symlinks, falling back to Windows junctions when
unprivileged symlinks are unavailable. Creating a directory through
a junction path can raise ``FileExistsError`` (WinError 183) even
with ``exist_ok=True`` and even for names that do not exist, so
directory creation resolves the existing ancestor to its real path
first and creates below that instead.

This is the single implementation: ``importer/data_sections.py``
loads it by path (importer and tools are sibling folders in both
source and packaged layouts).
"""

import os
from pathlib import Path


def resolve_path(path):
    """Resolve links in the existing part of ``path``.

    The non-existent tail is appended unchanged, so the result names
    the same location without passing through a symlink or junction.
    """
    path = Path(path)
    tail = []
    current = path
    while not current.exists() and not current.is_symlink():
        if current.parent == current:
            break
        tail.append(current.name)
        current = current.parent
    resolved = Path(os.path.realpath(current))
    for name in reversed(tail):
        resolved = resolved / name
    return resolved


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
