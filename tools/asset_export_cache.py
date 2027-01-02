"""Shared, content-addressed AssetStudio export cache with batched prefab dumps.

One AssetStudio process can load many staged bundles at once.  Previously the
prefab preparation stages spawned one ``dotnet`` process per prefab stem and
the orchestrator re-exported the same large bundles (main scene,
``resources.assets``) for every consumer.  This module provides:

* ``ExportCache.export`` -- a single export served from a retained cache
  keyed by the source fingerprint (name/size/mtime plus sampled content hash), the exact AssetStudio
  options and the managed-assembly fingerprint, so identical requests are
  exported once per game version, including across reimports.
* ``ExportCache.export_many`` -- many same-option bundle exports in a few
  batched AssetStudio processes (staged hard links, ``-g fileName``), split
  back into the exact per-bundle directory layout consumers already expect.
  With ``-g fileName`` AssetStudio groups by the *input file* name, so a
  batched dump lands in ``<bundle file name>_export/<CAB-source>/...``
  (the same layout ``model_bundle_cache`` and ``base_planner_skin``
  consume), not directly in ``<CAB-source>/...``; assuming the latter
  made every batch salvage nothing and silently fall back to one
  process per bundle.

Correctness rules: a batched result is only used for a job when it maps to
exactly one serialized source (identified by the prefab container recorded in
``assets.xml``) and that source's export folder is present and non-empty.
Jobs that cannot be split that way fall back to the previous
one-process-per-bundle export, without discarding the jobs that did split;
batching is disabled for the rest of the process only when a batch salvages
nothing.  A job whose split is missing listed assets falls back to a
per-bundle export for that job only: a batched --load-all export runs in an
isolated staging folder and may not resolve dependency bundles a
single-bundle export in the game directory can, so a partial split must
never be cached as canonical.  If the single export has the same gap, its
result is stored and accepted.
Cache entries are written
to a temporary directory, validated against a file manifest, then atomically
renamed; a corrupt or partial entry is discarded and re-exported.
Materialisation hard-links into the destination (copy fallback across
volumes): consumers may add new files, but must unlink before rewriting
an existing exported file so the shared cache entry is never mutated
through the link. Split folders hard-link for the same reason; the
batched output tree is deleted after storing, which only unlinks.

Unsupported dump types (transform, meshFilter, ...) are produced by
PathID chunks merged into one folder and asset list.  AssetStudio's
same-name file disambiguation (``Capsule.txt``, ``Capsule (2).txt``)
restarts per chunk, so the merge renumbers colliding files and their
asset-list entries together, keeping ``Name`` unique and
``Name + ".txt"`` pointing at that entry's own file.  Asset identity
is (Source, PathID, Type), not the chunk-local name: the same asset
re-exported across chunks dedupes to one entry and one file instead
of renumbering each re-export.
"""

import concurrent.futures
import json
import os
import re
import shutil
import subprocess
import threading
import time
import uuid
import xml.etree.ElementTree as ET
from pathlib import Path
from fs_utils import ensure_dir, format_child_status, is_transient_child_failure, normalize_command, normalize_env, normalize_windows_path, run_child, validate_windows_handoff_path
import cache_key as _cache_key
from prefab_dump import asset_file_stems, prefab_stem

# Producer identity for cache keys and the persisted
# batching-disabled marker: this module's code closure (split logic
# included), so a fix re-enables batching and re-exports instead of
# waiting for a manual version bump.  Computed once per process;
# parallel export workers may race the first computation.
_CODE_DIGEST = None
_CODE_DIGEST_LOCK = threading.Lock()


def _code_digest():
    global _CODE_DIGEST
    if _CODE_DIGEST is None:
        with _CODE_DIGEST_LOCK:
            if _CODE_DIGEST is None:
                _CODE_DIGEST = _cache_key.code_digest(
            [Path(__file__), Path(__file__).with_name("prefab_dump.py")]
        )
    return _CODE_DIGEST


BATCHING_MARKER = ".batching-disabled.json"
MANIFEST = "atlas-export-cache.json"
MAX_BATCH_BYTES = 32 * 1024 * 1024
MAX_BATCH_FILES = 24


def _unique_dir(parent, prefix, mkdir=None):
    """Create a fresh directory under ``parent``.

    Parallel sections share this cache on Windows through junctions.
    Creating a child through the junction path has been seen to raise
    FileExistsError (WinError 183) for every fresh uuid name, while
    reading cache hits through the same junction works -- so resolve
    the parent to its real target first and create there directly.
    A FileExistsError for a candidate that does not exist is not a
    name collision and retrying names cannot fix it; fall back to a
    sibling local directory (same volume, so the atomic rename into
    the cache still works) and log the original error.  An existing
    directory is never reused -- another export may own it.
    """
    mkdir = mkdir or os.mkdir
    parent = normalize_windows_path(os.path.realpath(normalize_windows_path(parent)))
    try:
        ensure_dir(parent, parents=True, exist_ok=True)
    except FileExistsError:
        if not parent.is_dir():
            raise
    last_error = None
    for _ in range(100):
        candidate = parent / (prefix + uuid.uuid4().hex)
        try:
            mkdir(candidate)
            return candidate
        except FileExistsError as error:
            last_error = error
            if os.path.lexists(candidate):
                continue
            break
    # Not a collision: the shared parent itself rejects creation.
    fallback_root = parent.parent / (
        parent.name + ".atlas-local-" + uuid.uuid4().hex
    )
    print(
        "[asset-export-cache] creating a directory in "
        f"{parent} failed ({last_error!r}); using local fallback "
        f"{fallback_root}",
        flush=True,
    )
    ensure_dir(fallback_root, parents=True)
    candidate = fallback_root / (prefix + uuid.uuid4().hex)
    mkdir(candidate)
    return candidate


def _walk_files(folder):
    """Yield ``(relative path, stat)`` for every file below ``folder``.

    One scandir + one stat per file: manifest validation and
    fingerprinting walk every file of every cache entry they touch
    (thousands of dump files for --load-all wreck prefabs), and the
    previous rglob walk statted each file three times.
    """
    stack = [(Path(folder), "")]
    while stack:
        current, prefix = stack.pop()
        with os.scandir(current) as entries:
            for entry in entries:
                relative = prefix + entry.name
                if entry.is_dir(follow_symlinks=False):
                    stack.append((Path(entry.path), relative + os.sep))
                elif entry.is_file():
                    yield relative, entry.stat()


def _stat_fingerprint(path):
    path = Path(path)
    if path.is_dir():
        return sorted(
            [
                relative,
                stat.st_size,
                stat.st_mtime_ns,
                _cache_key.sampled_digest(path / relative, stat.st_size),
            ]
            for relative, stat in _walk_files(path)
        )
    stat = path.stat()
    return [
        [
            path.name,
            stat.st_size,
            stat.st_mtime_ns,
            _cache_key.sampled_digest(path, stat.st_size),
        ]
    ]


def managed_fingerprint(managed):
    """MonoBehaviour dumps depend on the game assemblies; key on them too.

    Every Managed DLL, not only Assembly-CSharp: Unity/FMOD binding
    updates change dump output too.  ExportCache mixes this in
    itself; the helper stays for callers keying their own caches.
    """
    return _cache_key.managed_identity(managed)


_LOAD_ALL_SUFFIXES = (".bundle", ".assets", ".resS", ".resource")


def _load_all_dependencies(source, options):
    """Inputs AssetStudio may resolve for a ``--load-all`` export.

    Load-all follows serialized references into sibling bundles and
    scene files (resources.assets, sharedassets) beside the source,
    and bundle identity comes from the Addressables catalog.  Keying
    only the named source served stale dumps after a game update
    touched a dependency.  Identities are relative names/stats (and
    catalog content hashes), never absolute paths.  Non-load-all
    exports resolve nothing and key nothing extra.
    """
    if "--load-all" not in options:
        return []
    source = Path(source)
    folder = source if source.is_dir() else source.parent
    siblings = []
    if folder.is_dir():
        siblings = [
            _cache_key.stat_identity(path)
            for path in sorted(folder.iterdir())
            if path.is_file() and path.name.endswith(_LOAD_ALL_SUFFIXES)
        ]
    catalogs = []
    for candidate in (
        folder / "catalog.json",
        folder / "catalog.bin",
        folder.parent / "catalog.json",
        folder.parent / "catalog.bin",
        folder / "StreamingAssets/aa/catalog.json",
        folder / "StreamingAssets/aa/catalog.bin",
    ):
        if candidate.is_file():
            label = candidate.parent.name + "/" + candidate.name
            if label not in [name for name, _ in catalogs]:
                catalogs.append([label, _cache_key.file_digest(candidate)])
    return {"siblings": siblings, "catalogs": catalogs}


def _key_options(options):
    """Options as they affect the exported files, for cache keying.

    ``-r``/``--overwrite-existing`` only matters when writing into a
    non-empty folder; cache production always starts from a fresh
    temporary folder and materialisation replaces the destination, so
    it cannot change the result -- yet encyclopedia prefab dumps pass
    it and the otherwise identical overlay/ion/drillable/world-feature
    dumps do not, which split one export into two cache entries.
    ``--max-export-tasks`` is parallelism only (the batched path
    already stores its ``--max-export-tasks 2`` output under the
    caller's key on the same assumption).
    """
    result = []
    skip = False
    for option in options:
        if skip:
            skip = False
        elif option in ("-r", "--overwrite-existing"):
            continue
        elif option == "--max-export-tasks":
            skip = True
        else:
            result.append(option)
    return result


# Asset types AssetStudioModCLI accepts for ``-t``.  Anything else
# (gameObject, transform, meshFilter, ...) is rejected at argument
# parsing with a zero exit code and an empty output folder, which
# the cache then stored as a valid empty export: every capability
# prefab dump on a fresh import was empty that way, so fragment
# coverage never completed and legacy classification stayed off.
# Dump consumers still need those assets (Transform hierarchy,
# GameObject identity), so an unsupported dump type is produced by
# listing the source (``-m info``) and dumping the matching PathIDs
# without a type filter, the route model_bundle_cache uses.  A lone gameObject beside supported types needs no files:
# the asset list names every GameObject regardless of the filter.
SUPPORTED_ASSET_TYPES = {
    "tex2d",
    "tex2dArray",
    "sprite",
    "textAsset",
    "monoBehaviour",
    "font",
    "shader",
    "movieTexture",
    "audio",
    "video",
    "mesh",
    "all",
}
_ASSET_KIND_NAMES = {
    "tex2d": "Texture2D",
    "tex2dArray": "Texture2DArray",
    "sprite": "Sprite",
    "textAsset": "TextAsset",
    "font": "Font",
    "shader": "Shader",
    "movieTexture": "MovieTexture",
    "audio": "AudioClip",
    "video": "VideoClip",
    "mesh": "Mesh",
    "gameObject": "GameObject",
    "transform": "Transform",
    "rectTransform": "RectTransform",
    "meshFilter": "MeshFilter",
    "meshRenderer": "MeshRenderer",
    "skinnedMeshRenderer": "SkinnedMeshRenderer",
    "material": "Material",
    "monoBehaviour": "MonoBehaviour",
    "boxCollider": "BoxCollider",
    "sphereCollider": "SphereCollider",
    "capsuleCollider": "CapsuleCollider",
    "meshCollider": "MeshCollider",
}


def _asset_types(options):
    """``-t`` values in ``options``, split on commas/semicolons."""
    types = []
    for index, option in enumerate(options):
        if option in ("-t", "--asset-type") and index + 1 < len(options):
            types += [
                value
                for value in re.split(r"[,;]", options[index + 1])
                if value
            ]
    return types


def _unsupported_asset_types(options):
    return [
        value
        for value in _asset_types(options)
        if value not in SUPPORTED_ASSET_TYPES
    ]


def _needs_pathid_dump(options):
    """True when unsupported types need exported files, not just listing."""
    unsupported = _unsupported_asset_types(options)
    if not unsupported:
        return False
    supported = [
        value for value in _asset_types(options) if value in SUPPORTED_ASSET_TYPES
    ]
    return not (supported and set(unsupported) == {"gameObject"})


def _without_asset_types(options):
    result = []
    skip = False
    for option in options:
        if skip:
            skip = False
        elif option in ("-t", "--asset-type"):
            skip = True
        else:
            result.append(option)
    return result


def _supported_only_options(options):
    """Options with unsupported ``-t`` values dropped (listing covers them)."""
    result = []
    skip = False
    for option in options:
        if skip:
            skip = False
            kept = [
                value
                for value in re.split(r"[,;]", option)
                if value in SUPPORTED_ASSET_TYPES
            ]
            if kept:
                result += ["-t", ",".join(kept)]
        elif option in ("-t", "--asset-type"):
            skip = True
        else:
            result.append(option)
    return result


def _info_options(options):
    """Info-listing options for the same source as a dump request."""
    result = []
    skip = False
    for option in _without_asset_types(options):
        if skip:
            skip = False
            result.append("info")
        elif option in ("-m", "--mode"):
            result.append(option)
            skip = True
        elif option in ("--filter-by-name", "--filter-by-pathid",
                        "--filter-by-container", "--filter-by-text"):
            skip = True
        elif option == "--filter-with-regex":
            continue
        else:
            result.append(option)
    if "--export-asset-list" not in result:
        result += ["--export-asset-list", "xml"]
    return result


def _filename_format(options):
    """The ``-f`` filename format in ``options``, or None for default.

    With no ``-f`` AssetStudio names dump files after the asset and
    disambiguates same-named assets within one run (``Capsule.txt``,
    ``Capsule (2).txt``, ...), with the asset list's ``Name``
    carrying the same disambiguated stem: consumers such as the
    Aurora scene loader open ``Name + ".txt"`` and assert the
    PathID inside.  ``pathID`` and ``assetName_pathID`` naming
    instead keep ``Name`` as the authored name, duplicates included.
    """
    result = None
    for index, option in enumerate(options):
        if option == "-f" and index + 1 < len(options):
            result = options[index + 1]
    return result


def _entry_key(entry):
    """Asset identity across dump chunks: (Source, PathID, Type).

    ``Name`` is excluded: it is chunk-local disambiguation, not
    identity.  The same asset re-exported in several PathID chunks
    (dependency/cross-source expansion under ``--load-all``) carries
    a different suffixed name per chunk (``PrefabSpawn`` in one,
    ``PrefabSpawn (11)`` in another), so keying on Name treated each
    re-export as a distinct asset and renumbered its file instead of
    deduping it.  An entry with no PathID has no identity to dedupe
    on, so it falls back to its name rather than collapsing every
    PathID-less entry of a type into one.
    """
    path_id = entry.findtext("PathID")
    if path_id is None:
        return (
            entry.findtext("Source"),
            None,
            entry.findtext("Type"),
            entry.findtext("Name"),
        )
    return (
        entry.findtext("Source"),
        path_id,
        entry.findtext("Type"),
    )


def _set_entry_name(entry, name):
    element = entry.find("Name")
    if element is None:
        element = ET.SubElement(entry, "Name")
    element.text = name


class _ChunkMerge:
    """Merge PathID dump chunks into one folder and asset list.

    AssetStudio's same-name disambiguation is chunk-local: the
    second ``Capsule`` of one chunk and the first ``Capsule`` of
    the next both land as ``Capsule.txt``/``Capsule (2).txt`` with
    matching asset-list names, so a naive merge either overwrites
    or (previously) raised on conflicting files, failing fresh
    Aurora shape/hazards imports.  Renumber instead: a file whose
    name is already taken by different content, or whose asset
    name duplicates an earlier chunk's, is copied under the next
    free ``Name (n)`` stem and its asset-list entry renamed to
    match, restoring the single-run invariant that ``Name`` is
    unique and ``Name + ".txt"`` is that asset's file.  The same
    asset re-exported in several chunks (same Source/PathID/Type,
    chunk-local name differing) dedupes to one entry and one file:
    its later claimed files are neither copied nor renumbered.  If
    the first occurrence was listed but not exported, a later
    chunk's file lands under the merged entry's name instead of its
    chunk-local one.  Distinct assets that merely share a name, or
    share identical bytes, still renumber as above.  Under
    ``pathID`` naming a conflicting file cannot be renamed without
    breaking PathID resolution, so that still raises.
    """

    def __init__(self, produced, options, source_name):
        self.produced = produced
        self.source_name = source_name
        self.filename_format = _filename_format(options)
        # Only default naming makes Name the file stem; other
        # formats keep authored duplicate names legitimately.
        self.name_is_stem = self.filename_format is None
        self.entries = []
        self.seen_entries = set()
        # Identity -> merged entry, and identity -> landed file stem,
        # so a re-exported asset's later files dedupe against the
        # file (or listed-but-unexported entry) already merged.
        self.entry_by_identity = {}
        self.landed_stems = {}
        self.merged_names = set()
        self.reserved_names = set()
        self.taken_stems = set()

    def _unique_name(self, base, stem, name, parent, chunk_names):
        """Next free ``Root (n)`` name and file stem for a rename."""
        root = re.sub(r" \(\d+\)$", "", base)
        number = 2
        while True:
            candidate = f"{root} ({number})"
            number += 1
            if candidate == base:
                continue
            if (
                candidate in self.merged_names
                or candidate in self.reserved_names
                or candidate in chunk_names
                or candidate in self.taken_stems
            ):
                continue
            if name and stem.startswith(name):
                new_stem = candidate + stem[len(name):]
            else:
                new_stem = candidate
            if new_stem in self.taken_stems:
                continue
            if (self.produced / parent / new_stem).exists():
                continue
            return candidate, new_stem

    def merge(self, folder):
        chunk_entries = []
        listing = folder / "assets.xml"
        if listing.is_file():
            chunk_entries = list(ET.parse(listing).getroot())
        chunk_names = {
            entry.findtext("Name")
            for entry in chunk_entries
            if entry.findtext("Name")
        }
        claimed = set()
        unclaimed_stems = []

        def claim(stem):
            # The chunk entry whose file this is: its name is the
            # stem (default naming) or a name-bearing variant such
            # as "Name @PathID".  A bare PathID stem is not claimed:
            # renaming its entry would not move PathID resolution.
            for entry in chunk_entries:
                if id(entry) in claimed:
                    continue
                name = entry.findtext("Name")
                if not name:
                    continue
                if stem == name or stem in asset_file_stems(
                    name, entry.findtext("PathID")
                )[1:]:
                    claimed.add(id(entry))
                    return entry
            return None

        for path in sorted(folder.rglob("*")):
            if not path.is_file():
                continue
            relative = path.relative_to(folder)
            if relative == Path("assets.xml"):
                continue
            stem, suffix = path.stem, path.suffix
            parent = relative.parent
            entry = claim(stem)
            name = entry.findtext("Name") if entry is not None else None
            identity = _entry_key(entry) if entry is not None else None
            if identity is not None and identity in self.landed_stems:
                # Same asset already landed a file from an earlier
                # chunk (or earlier in this chunk): its chunk-local
                # name differs, so neither copy nor renumber this
                # re-export -- one asset, one file.
                continue
            merged_entry = (
                self.entry_by_identity.get(identity)
                if identity is not None
                else None
            )
            if merged_entry is not None and self.name_is_stem:
                # Listed but not exported in an earlier chunk; this
                # chunk exported it under a chunk-local name.  Land
                # the file under the merged entry's name so
                # ``Name + ".txt"`` resolves to it.
                merged_name = merged_entry.findtext("Name")
                if merged_name and stem != merged_name:
                    target = (
                        self.produced / parent / (merged_name + suffix)
                    )
                    if target.is_file() and (
                        target.read_bytes() != path.read_bytes()
                    ):
                        # The merged name's stem is occupied by
                        # different content (an unclaimed descriptor
                        # landed there): renumber the merged entry
                        # and this file together, reserving the old
                        # name so it is not reused.
                        candidate, _ = self._unique_name(
                            merged_name,
                            merged_name,
                            merged_name,
                            parent,
                            chunk_names,
                        )
                        self.merged_names.discard(merged_name)
                        self.reserved_names.add(merged_name)
                        _set_entry_name(merged_entry, candidate)
                        self.reserved_names.add(candidate)
                        self.merged_names.add(candidate)
                        merged_name = candidate
                        target = (
                            self.produced / parent / (merged_name + suffix)
                        )
                    if not target.is_file():
                        ensure_dir(
                            target.parent, parents=True, exist_ok=True
                        )
                        shutil.copy2(path, target)
                    self.taken_stems.add(merged_name)
                    self.landed_stems[identity] = merged_name
                    continue
            same_asset = (
                identity is not None and identity in self.seen_entries
            )
            duplicate_name = (
                self.name_is_stem
                and name is not None
                and name in self.merged_names
                and not same_asset
            )
            target = self.produced / relative
            identical = (
                target.is_file()
                and target.read_bytes() == path.read_bytes()
            )
            if identical and not duplicate_name:
                # Same asset (or same bytes) already merged.
                self.taken_stems.add(stem)
                if identity is not None:
                    self.landed_stems[identity] = stem
                continue
            if target.is_file() or duplicate_name:
                if self.filename_format == "pathID":
                    raise RuntimeError(
                        "PathID dump chunks produced conflicting "
                        f"{relative} for {self.source_name}"
                    )
                candidate, new_stem = self._unique_name(
                    name or stem, stem, name, parent, chunk_names
                )
                target = self.produced / parent / (new_stem + suffix)
                if entry is not None:
                    _set_entry_name(entry, candidate)
                    self.reserved_names.add(candidate)
                landed = new_stem
            else:
                landed = stem
            ensure_dir(target.parent, parents=True, exist_ok=True)
            shutil.copy2(path, target)
            self.taken_stems.add(landed)
            if identity is not None:
                self.landed_stems[identity] = landed
            if entry is None:
                unclaimed_stems.append(landed)

        for entry in chunk_entries:
            identity = _entry_key(entry)
            if identity in self.seen_entries:
                # Same asset re-exported in this or an earlier
                # chunk under a chunk-local name: one merged entry.
                continue
            name = entry.findtext("Name")
            landed_stem = self.landed_stems.get(identity)
            if (
                self.name_is_stem
                and landed_stem
                and landed_stem != name
                and landed_stem not in self.merged_names
                and landed_stem not in self.reserved_names
            ):
                # This chunk listed the asset twice and only the
                # duplicate occurrence exported a file, under its
                # chunk-local stem: name the merged entry after the
                # landed file so ``Name + ".txt"`` resolves.
                _set_entry_name(entry, landed_stem)
                self.reserved_names.add(landed_stem)
                name = landed_stem
            if self.name_is_stem and name and name in self.merged_names:
                # Duplicate name with no renamed file above: the
                # asset was listed but not exported, or its file
                # is an unclaimed suffixed stem from this chunk.
                # Renumber the entry so the merged list keeps
                # single-run name uniqueness either way.
                assigned = next(
                    (
                        stem
                        for stem in unclaimed_stems
                        if re.fullmatch(
                            re.escape(name) + r" \(\d+\)", stem
                        )
                        and stem not in self.merged_names
                    ),
                    None,
                )
                if assigned is not None:
                    unclaimed_stems.remove(assigned)
                    candidate = assigned
                else:
                    candidate, _ = self._unique_name(
                        name, name, name, Path("."), chunk_names
                    )
                _set_entry_name(entry, candidate)
                self.reserved_names.add(candidate)
                name = candidate
            self.seen_entries.add(identity)
            self.entry_by_identity[identity] = entry
            self.entries.append(entry)
            if name:
                self.merged_names.add(name)


_LOAD_ALL_UNSET = object()


def cache_key(source, options, extra=(), load_all=_LOAD_ALL_UNSET):
    """Cache key for one export request.

    ``load_all`` lets ExportCache pass its memoised
    ``_load_all_dependencies`` result instead of rescanning every
    sibling bundle per job; the payload (and therefore the key) is
    exactly what an unmemoised call computes.
    """
    options = [str(o) for o in options]
    if load_all is _LOAD_ALL_UNSET:
        load_all = _load_all_dependencies(source, options)
    payload = {
        "code": _code_digest(),
        "source": _stat_fingerprint(source),
        "options": _key_options(options),
        "extra": list(extra),
        "load_all": load_all,
    }
    return _cache_key.payload_digest(payload)[:32]


def _manifest(folder):
    return {
        relative: [stat.st_size, stat.st_mtime_ns]
        for relative, stat in sorted(_walk_files(folder))
        if Path(relative).name != MANIFEST
    }


def _valid_entry(folder):
    marker = folder / MANIFEST
    if not marker.is_file():
        return False
    try:
        recorded = json.loads(marker.read_text(encoding="utf-8-sig"))["files"]
    except (ValueError, KeyError, OSError):
        return False
    # An empty manifest is a poisoned entry (zero-exit empty export
    # cached as valid), never a hit: re-export and replace it.
    return bool(recorded) and recorded == _manifest(folder)


def _remove_destination(destination):
    """Delete a materialisation target without following links."""
    destination = Path(destination)
    if destination.is_symlink():
        destination.unlink()
        return
    if not destination.exists():
        return
    if destination.is_file():
        destination.unlink()
        return
    files, dirs = [], []
    stack = [destination]
    while stack:
        current = stack.pop()
        dirs.append(current)
        with os.scandir(current) as entries:
            for entry in entries:
                child = Path(entry.path)
                if entry.is_symlink() or not entry.is_dir(follow_symlinks=False):
                    files.append(child)
                else:
                    stack.append(child)

    def unlink(child):
        try:
            child.unlink()
        except OSError:
            pass

    with concurrent.futures.ThreadPoolExecutor(
        max_workers=_cache_key.capped_workers(min(8, max(2, os.cpu_count() or 2)))
    ) as pool:
        list(pool.map(unlink, files))
    for folder in sorted(dirs, key=lambda p: len(p.parts), reverse=True):
        try:
            folder.rmdir()
        except OSError:
            shutil.rmtree(folder, ignore_errors=True)


def _materialise(entry, destination, mode="link"):
    """Place a cache entry at ``destination``; returns link/copy stats.

    Hard-links share inodes with the cache entry, so a consumer
    rewriting a file in place would corrupt the entry: consumers
    unlink before writing (new files are always safe). ``mode="copy"``
    keeps the old copy semantics for a consumer that cannot.
    """
    entry, destination = Path(entry), Path(destination)
    _remove_destination(destination)
    ensure_dir(destination.parent, parents=True, exist_ok=True)
    files = [
        (relative, stat.st_size)
        for relative, stat in _walk_files(entry)
        if Path(relative).name != MANIFEST
    ]
    ensure_dir(destination, parents=True, exist_ok=True)
    for relative, _ in files:
        ensure_dir((destination / relative).parent, parents=True, exist_ok=True)

    def place(item):
        relative, size = item
        source, target = entry / relative, destination / relative
        if mode == "link":
            try:
                os.link(source, target)
                return size, True
            except OSError:
                pass
        shutil.copy2(source, target)
        return size, False

    if len(files) > 1:
        with concurrent.futures.ThreadPoolExecutor(
            max_workers=_cache_key.capped_workers(min(8, max(2, os.cpu_count() or 2)))
        ) as pool:
            results = list(pool.map(place, files))
    else:
        results = [place(item) for item in files]
    copied = [size for size, linked in results if not linked]
    return {
        "files": len(results),
        "linked": len(results) - len(copied),
        "copied": len(copied),
        "copied_bytes": sum(copied),
    }


def _chunks(jobs):
    group, size = [], 0
    for job in jobs:
        n = Path(job["source"]).stat().st_size
        if group and (size + n > MAX_BATCH_BYTES or len(group) >= MAX_BATCH_FILES):
            yield group
            group, size = [], 0
        group.append(job)
        size += n
    if group:
        yield group


def _batched_options(options, filter_ids=None):
    """Rewrite per-bundle options for one multi-bundle AssetStudio load."""
    result = []
    skip = False
    for index, option in enumerate(options):
        if skip:
            skip = False
            continue
        if option == "-g":
            result += ["-g", "fileName"]
            skip = True
        elif option == "--filter-by-pathid" and filter_ids is not None:
            result += [option, ",".join(filter_ids)]
            skip = True
        elif option == "--max-export-tasks":
            skip = True
        else:
            result.append(option)
    if "-g" not in result:
        result += ["-g", "fileName"]
    if "--export-asset-list" not in result:
        result += ["--export-asset-list", "xml"]
    result += ["--max-export-tasks", "2"]
    return result


class ExportCache:
    """AssetStudio exports shared across consumers and reimports.

    ``runner`` optionally replaces the subprocess call (the orchestrator
    passes its progress/cancel-aware runner); it receives the full command
    list and must raise on failure.  ``extra_fingerprint`` values (for
    example the managed assembly stat) are mixed into every cache key.
    ``logger`` receives one-line cache diagnostics (hit/miss summaries and
    batch split failures); it defaults to printing, which the importer
    captures into the import log for tool processes.  The orchestrator
    passes its emit() instead, since its own stdout is a JSON protocol.
    """

    def __init__(
        self,
        root,
        dotnet,
        assetstudio,
        managed,
        runner=None,
        extra_fingerprint=(),
        workers=None,
        logger=None,
    ):
        # Resolve junctions/symlinks: creating cache entries through a
        # Windows junction path can fail with WinError 183 even though
        # reads through it work, so operate on the real target.
        root = normalize_windows_path(root)
        ensure_dir(root, parents=True, exist_ok=True)
        self.root = normalize_windows_path(os.path.realpath(root))
        self.dotnet = str(normalize_windows_path(dotnet))
        self.assetstudio = normalize_windows_path(assetstudio)
        self.managed = normalize_windows_path(managed)
        self.runner = runner
        # Producer identity owned here so no caller can forget it:
        # the whole AssetStudio directory (main DLL plus siblings),
        # the dotnet runtime, and every Managed assembly.  Caller
        # extras remain for anything beyond that.
        self._assetstudio_fingerprint = _cache_key.binary_digest(
            self.assetstudio
        )
        self.extra = [
            *extra_fingerprint,
            self._assetstudio_fingerprint,
            _cache_key.dotnet_identity(self.dotnet),
            managed_fingerprint(self.managed),
        ]
        self.workers = _cache_key.capped_workers(workers or min(4, os.cpu_count() or 2))
        self._batching = True
        self._lock = threading.Lock()
        self._logger = logger
        # Parallel stages requesting the same export share one
        # in-flight AssetStudio process instead of each missing the
        # cache and exporting the same bundle concurrently.
        self._key_locks = {}
        self._key_locks_guard = threading.Lock()
        # Load-all dependency identities memoised per folder (see
        # _load_all): one sibling scan per ExportCache instead of
        # statting and sample-hashing every sibling bundle for every
        # job.  Game files do not change during an import, and each
        # stage process builds a fresh ExportCache, so a game update
        # between imports still rekeys.  Values are shared between
        # jobs and must be treated as immutable.
        self._load_all_memo = {}
        self._load_all_locks = {}
        self._load_all_guard = threading.Lock()
        self.spawns = 0
        self.stats = {
            "hits": 0,
            "misses": 0,
            "materialised_linked": 0,
            "materialised_copied": 0,
            "materialised_copied_bytes": 0,
            "stage_copied": 0,
            "stage_copied_bytes": 0,
        }

    def _key_lock(self, key):
        with self._key_locks_guard:
            return self._key_locks.setdefault(key, threading.Lock())

    def _load_all(self, source, options):
        """Memoised ``_load_all_dependencies`` for this cache.

        The dependency identity is a function of the source folder
        and whether ``--load-all`` is set -- nothing else in the
        options can change it -- so that pair is the memo key.
        Keying on the full options would defeat the memo for jobs
        whose options differ per bundle (world-features raw exports
        each carry their own ``--filter-by-pathid`` list) and rescan
        every sibling bundle per job.  A per-folder lock makes
        parallel workers share the first scan instead of racing it;
        a failed scan is not memoised.
        """
        source = Path(source)
        folder = source if source.is_dir() else source.parent
        memo_key = (os.path.abspath(folder), "--load-all" in options)
        with self._load_all_guard:
            lock = self._load_all_locks.setdefault(memo_key, threading.Lock())
        with lock:
            if memo_key not in self._load_all_memo:
                self._load_all_memo[memo_key] = _load_all_dependencies(
                    source, options
                )
            return self._load_all_memo[memo_key]

    def _cache_key(self, source, options):
        return cache_key(
            source, options, self.extra, load_all=self._load_all(source, options)
        )

    def _record_materialise(self, result):
        with self._lock:
            self.stats["materialised_linked"] += result["linked"]
            self.stats["materialised_copied"] += result["copied"]
            self.stats["materialised_copied_bytes"] += result["copied_bytes"]

    def summary(self):
        return (
            f"export cache totals: {self.stats['hits']} hit(s), "
            f"{self.stats['misses']} miss(es), {self.spawns} AssetStudio "
            f"spawn(s), materialised {self.stats['materialised_linked']:,} "
            f"linked / {self.stats['materialised_copied']:,} copied "
            f"({self.stats['materialised_copied_bytes']:,} bytes)"
        )

    def _log(self, message):
        if self._logger is not None:
            self._logger(message)
        else:
            print("[asset-export-cache] " + message, flush=True)

    # The prefab stages run as separate processes (overlay, ion,
    # capabilities, drillables, world features, encyclopedia), so an
    # in-process "batching is broken" decision still paid for one
    # wasted batch -- up to ``workers`` in parallel -- in every stage.
    # Persist layout-signature failures in the cache root, keyed by
    # split-logic code digest and AssetStudio build, so later stages go
    # straight to per-bundle exports.  Data-dependent failures
    # (ambiguous containers and the like) are not persisted: another
    # chunk may split fine.
    def _batching_marker(self):
        try:
            marker = json.loads(
                (self.root / BATCHING_MARKER).read_text(encoding="utf-8-sig")
            )
        except (ValueError, OSError):
            return None
        if (
            marker.get("code") == _code_digest()
            and marker.get("assetstudio") == self._assetstudio_fingerprint
        ):
            return marker.get("reason") or "layout failure"
        return None

    def _disable_batching(self, reason, persist=False):
        self._batching = False
        if not persist:
            return
        try:
            ensure_dir(self.root, parents=True, exist_ok=True)
            marker = {
                "code": _code_digest(),
                "assetstudio": self._assetstudio_fingerprint,
                "reason": str(reason)[:300],
            }
            temporary = self.root / (".marker-" + uuid.uuid4().hex)
            temporary.write_text(json.dumps(marker) + "\n", encoding="utf-8")
            os.replace(temporary, self.root / BATCHING_MARKER)
        except OSError:
            pass

    # -- single export ----------------------------------------------------
    def _command(self, source, destination, options):
        destination = validate_windows_handoff_path(destination)
        return normalize_command([
            self.dotnet,
            str(self.assetstudio),
            str(source),
            "-o",
            str(destination),
            "--assembly-folder",
            str(self.managed),
            *[str(o) for o in options],
        ])

    def _run(self, command, log=None):
        command = normalize_command(command)
        for arg in command:
            if isinstance(arg, str) and (arg[1:3] in (":\\", ":/") or arg.startswith("\\\\")):
                validate_windows_handoff_path(arg)
        # AssetStudio writes into a caller-owned temporary destination.
        # A helper that dies during Windows DLL initialisation can leave
        # a partial tree there; clear only that -o directory before a
        # retry so the next attempt cannot inherit half an export.
        destination = None
        if "-o" in command:
            destination = Path(command[command.index("-o") + 1])

        def clear_partial(_attempt, _failure):
            if destination is not None and destination.is_dir():
                for child in destination.iterdir():
                    if child.is_dir() and not child.is_symlink():
                        shutil.rmtree(child, ignore_errors=True)
                    else:
                        child.unlink(missing_ok=True)

        if self.runner is not None:
            # The importer runner is the single retry layer for this
            # path (it clears the -o destination before retrying);
            # retrying here as well would multiply attempts.
            with self._lock:
                self.spawns += 1
            self.runner(command)
            return
        env = normalize_env(dict(os.environ, DOTNET_ROLL_FORWARD="Major"))

        def counted_logger(message):
            self._log("AssetStudio " + message)

        # run_child retries internally; count the first spawn here and
        # each retry in before_retry.
        with self._lock:
            self.spawns += 1

        def before_retry(attempt, failure):
            with self._lock:
                self.spawns += 1
            clear_partial(attempt, failure)

        if log is not None:
            ensure_dir(Path(log).parent, parents=True, exist_ok=True)
            with Path(log).open("a", encoding="utf-8") as stream:
                run_child(
                    command,
                    env=env,
                    stdout=stream,
                    stderr=stream,
                    check=True,
                    retry_transient=True,
                    logger=counted_logger,
                    before_retry=before_retry,
                )
        else:
            run_child(
                command,
                env=env,
                check=True,
                retry_transient=True,
                logger=counted_logger,
                before_retry=before_retry,
            )

    def _produce(self, source, produced, options, log=None):
        """Run one export into ``produced``, rewriting rejected types.

        Unsupported ``-t`` values beside supported ones are dropped
        when the asset list alone covers them (gameObject).  Types
        whose files consumers read (transform, meshFilter, a lone
        gameObject) are dumped by PathID: an info listing names
        every asset and its kind, then unfiltered dump chunks
        export exactly the requested kinds.  The info asset list is
        kept when nothing matches, so a host with no such component
        still counts as scanned rather than missing.
        """
        if not _unsupported_asset_types(options):
            self._run(self._command(source, produced, options), log)
            self._listing_if_empty(source, produced, options, log)
            return
        if not _needs_pathid_dump(options):
            self._run(
                self._command(source, produced, _supported_only_options(options)),
                log,
            )
            self._listing_if_empty(source, produced, options, log)
            return
        kinds = {
            _ASSET_KIND_NAMES.get(value, value[:1].upper() + value[1:])
            for value in _asset_types(options)
        }
        base = _without_asset_types(options)
        info_options = _info_options(options)
        info = _unique_dir(self.root, ".info-")
        try:
            self._run(self._command(source, info, info_options), log)
            listing = info / "assets.xml"
            ids = []
            seen_ids = set()
            if listing.is_file():
                for entry in ET.parse(listing).getroot():
                    if entry.findtext("Type") in kinds:
                        ident = entry.findtext("PathID")
                        # PathIDs repeat across loaded sources;
                        # dumping an id twice only rewrites files.
                        if ident is not None and ident not in seen_ids:
                            seen_ids.add(ident)
                            ids.append(ident)
            if not ids:
                if listing.is_file():
                    shutil.copy2(listing, produced / "assets.xml")
                return
            # Each chunk dumps into its own folder, then files and
            # asset lists merge.  Dumping chunks into one folder
            # left only one chunk's assets.xml standing (the list
            # is filter-scoped and later chunks overwrite or skip
            # it), so consumers indexing by that list saw a
            # truncated dump: Aurora shape/hazards and overlay
            # sites failed on fresh imports with missing
            # MeshFilters and Transforms that were on disk but
            # unlisted.  Separate folders also keep a transient
            # retry's partial-clear from wiping earlier chunks.
            # Same-name disambiguation (Capsule.txt, Capsule
            # (2).txt, ...) is chunk-local, so the merge renumbers
            # colliding files and their asset-list entries rather
            # than treating them as conflicts; see _ChunkMerge.
            merge = _ChunkMerge(produced, options, source.name)
            for start in range(0, len(ids), 700):
                chunk = [
                    *base,
                    "--filter-by-pathid",
                    ",".join(ids[start : start + 700]),
                ]
                folder = _unique_dir(self.root, ".chunk-")
                try:
                    self._run(self._command(source, folder, chunk), log)
                    merge.merge(folder)
                finally:
                    shutil.rmtree(folder, ignore_errors=True)
            entries = merge.entries
            if entries:
                document = ET.Element("Assets")
                for entry in entries:
                    document.append(entry)
                ET.ElementTree(document).write(
                    produced / "assets.xml",
                    encoding="utf-8",
                    xml_declaration=True,
                )
            elif listing.is_file():
                # No chunk wrote a list; the info listing at least
                # names every requested asset.
                shutil.copy2(listing, produced / "assets.xml")
        finally:
            shutil.rmtree(info, ignore_errors=True)


    def _listing_if_empty(self, source, produced, options, log=None):
        """Keep an info listing when a typed dump exported nothing.

        A bundle with no assets of the requested types exports an
        empty folder with no asset list, which consumers cannot
        tell from a dump that never ran: a scenery prefab with no
        MonoBehaviour stayed unscanned for fragment coverage
        forever.  The listing proves which kinds the source holds.
        """
        if any(path.is_file() for path in produced.rglob("*")):
            return
        info = _unique_dir(self.root, ".info-")
        try:
            self._run(
                self._command(source, info, _info_options(options)), log
            )
            listing = info / "assets.xml"
            if listing.is_file():
                shutil.copy2(listing, produced / "assets.xml")
        finally:
            shutil.rmtree(info, ignore_errors=True)

    def _store(self, key, produced):
        """Validate and atomically publish a produced export directory."""
        manifest = _manifest(produced)
        if not manifest:
            # Export and info listing both produced nothing: broken
            # tool or source.  Fail loudly instead of caching an
            # empty entry every later lookup would trust.
            raise RuntimeError(
                "AssetStudio export produced no files and no asset "
                f"listing (cache key {key}); refusing to cache it"
            )
        (produced / MANIFEST).write_text(
            json.dumps({"files": manifest}) + "\n",
            encoding="utf-8",
        )
        entry = self.root / key
        with self._lock:
            if self._valid(entry):
                shutil.rmtree(produced, ignore_errors=True)
                return entry
            if entry.exists():
                _remove_destination(entry)
            os.replace(produced, entry)
        return entry

    def _valid(self, entry):
        # Full manifest validation on every lookup: materialised
        # files are hard-links into the entry, so a consumer writing
        # through a link must be detected and re-exported rather
        # than trusted from an in-process memo.
        return _valid_entry(entry)

    def _entry_for(self, source, options):
        key = self._cache_key(source, options)
        entry = self.root / key
        return key, entry if self._valid(entry) else None

    def cached(self, source, options):
        return self._entry_for(Path(source), [str(o) for o in options])[1] is not None

    def export(
        self, source, destination, options, log=None, stats=None, _key=None
    ):
        """Export one source, reusing the cache when the request repeats.

        Identical concurrent requests serialise on the cache key: the
        first exports, the rest hit the stored entry. ``stats``, when
        given, receives hit/spawn/materialisation details so callers
        do not need a separate cache probe (which re-walked the entry).
        ``_key`` is the key export_many already computed for this job,
        passed by the per-bundle fallback so it does not fingerprint
        the source a second time; the fallback's ``--max-export-tasks``
        cap is excluded from keying, so the key still matches.
        """
        source, destination = Path(source), Path(destination)
        options = [str(o) for o in options]
        ensure_dir(self.root, parents=True, exist_ok=True)
        key = _key if _key is not None else self._cache_key(source, options)
        spawns_before = self.spawns
        with self._key_lock(key):
            entry = self.root / key
            hit = self._valid(entry)
            with self._lock:
                self.stats["hits" if hit else "misses"] += 1
            self._log(
                f"export cache {'hit' if hit else 'miss'}: " + source.name
            )
            if not hit:
                produced = _unique_dir(self.root, ".tmp-")
                try:
                    self._produce(source, produced, options, log)
                    entry = self._store(key, produced)
                except BaseException:
                    shutil.rmtree(produced, ignore_errors=True)
                    raise
        result = _materialise(entry, destination)
        self._record_materialise(result)
        if stats is not None:
            stats.update(
                hit=hit,
                spawns=self.spawns - spawns_before,
                materialised=result,
            )
        return destination

    # -- batched export ---------------------------------------------------
    def export_many(self, jobs):
        """Export many bundles; ``jobs`` are dicts with source/destination/
        options and an optional ``stem`` (prefab stem used to identify the
        serialized source in the batched asset list) and ``log``.

        Returns ``{destination: source_name}`` for jobs whose serialized
        source was identified, which lets a follow-up filtered export (for
        example raw colliders) split its batch the same way.
        """
        ensure_dir(self.root, parents=True, exist_ok=True)
        if self._batching:
            reason = self._batching_marker()
            if reason is not None:
                self._batching = False
                self._log(
                    "batched exports disabled by an earlier stage "
                    f"({reason}); using per-bundle exports"
                )
        identified = {}
        pending = []
        duplicates = []
        seen_keys = set()
        hit_jobs = []
        for job in jobs:
            job = dict(job)
            job["source"] = Path(job["source"])
            job["destination"] = Path(job["destination"])
            job["options"] = [str(o) for o in job["options"]]
            key, entry = self._entry_for(job["source"], job["options"])
            job["key"] = key
            if entry is not None:
                hit_jobs.append((job, entry))
            elif key in seen_keys:
                # Same source and options requested twice in one call:
                # export once, materialise the stored entry per job.
                duplicates.append(job)
            else:
                seen_keys.add(key)
                pending.append(job)
        hits = len(hit_jobs)

        def materialise_hit(pair):
            job, entry = pair
            result = _materialise(
                entry, job["destination"], job.get("materialise", "link")
            )
            self._record_materialise(result)
            return job["destination"], _single_source(job["destination"])

        if hit_jobs:
            with concurrent.futures.ThreadPoolExecutor(
                max_workers=self.workers
            ) as pool:
                for destination, source in pool.map(materialise_hit, hit_jobs):
                    if source:
                        identified[destination] = source
        with self._lock:
            self.stats["hits"] += hits
            self.stats["misses"] += len(pending)
        # One summary line instead of a line per job: some callers pass
        # over a thousand prefab jobs.  Split failures log individually.
        self._log(
            f"export cache: {hits} hit(s), {len(pending)} miss(es) "
            f"of {hits + len(pending) + len(duplicates)} requested export(s)"
            + (
                f" ({len(duplicates)} duplicate request(s) shared)"
                if duplicates
                else ""
            )
        )
        groups = {}
        for job in pending:
            # Jobs differing only by --filter-by-pathid values batch together
            # with the union of ids; the split keeps each job's subset.
            normalised = []
            skip = False
            for option in job["options"]:
                if skip:
                    normalised.append("*")
                    skip = False
                else:
                    normalised.append(option)
                    skip = option == "--filter-by-pathid"
            groups.setdefault(tuple(normalised), []).append(job)
        for options, group in groups.items():
            # Deterministic chunking regardless of caller ordering.
            group.sort(key=lambda j: (j["source"].name, str(j["destination"])))
            chunks = list(_chunks(group))
            with concurrent.futures.ThreadPoolExecutor(
                max_workers=self.workers
            ) as pool:
                results = list(
                    pool.map(
                        lambda c: self._export_chunk(c, c[0]["options"]), chunks
                    )
                )
            for result in results:
                identified.update(result)
        for job in duplicates:
            entry = self.root / job["key"]
            if not self._valid(entry):
                raise RuntimeError(
                    "Shared export did not produce a cache entry for "
                    + job["source"].name
                )
            result = _materialise(
                entry, job["destination"], job.get("materialise", "link")
            )
            self._record_materialise(result)
            source = _single_source(job["destination"])
            if source:
                identified[job["destination"]] = source
        self._log(self.summary())
        return identified

    def _export_chunk(self, chunk, options):
        identified = {}
        failed = list(chunk)
        # PathID dumps are per-source (ids collide across bundles),
        # so those jobs take the per-bundle fallback below.
        if self._batching and len(chunk) > 1 and not _needs_pathid_dump(options):
            try:
                identified, failures = self._export_batched(chunk, options)
            except _BatchSplitError as error:
                # The whole batch layout is unusable; never pay for a
                # wasted batch again, in this or later stage processes.
                self._disable_batching(error, persist=True)
                self._log(
                    f"batched export of {len(chunk)} bundles could not be "
                    f"split ({error}); falling back to per-bundle exports "
                    "and disabling batching"
                )
            else:
                failed = [job for job, _ in failures]
                for job, reason in failures:
                    self._log(
                        "batched export could not be split for "
                        + job["source"].name
                        + f" ({reason}); falling back to a per-bundle export"
                    )
                if failures and not identified:
                    # Every source folder missing is a layout signature,
                    # not bad data: persist it for later stages.
                    layout = all(
                        reason.startswith("export folder for source")
                        for _, reason in failures
                    )
                    self._disable_batching(failures[0][1], persist=layout)
                    self._log(
                        "batched export salvaged no bundles; "
                        "disabling batching for this process"
                        + (" and later stages" if layout else "")
                    )
        # Per-bundle fallback in parallel up to the worker bound: a
        # single-chunk caller (ion pedestals, drillables) otherwise
        # serialises every fallback process.  Cap each process's own
        # export tasks so parallel processes do not oversubscribe the
        # machine (AssetStudio defaults to one task per core); the cap
        # is excluded from the cache key, so the entry stays shared
        # with the canonical options.  The importer passes workers=1
        # for its progress/cancel runner and keeps sequential,
        # uncapped exports.
        def fallback(job):
            options = job["options"]
            if self.workers > 1:
                options = [*options, "--max-export-tasks", "2"]
            self.export(
                job["source"],
                job["destination"],
                options,
                log=job.get("log"),
                _key=job.get("key"),
            )
            return job["destination"], _single_source(job["destination"])

        if len(failed) > 1 and self.workers > 1:
            with concurrent.futures.ThreadPoolExecutor(
                max_workers=self.workers
            ) as pool:
                results = list(pool.map(fallback, failed))
        else:
            results = [fallback(job) for job in failed]
        for destination, source in results:
            if source:
                identified[destination] = source
        return identified

    def _export_batched(self, chunk, options):
        staging = _unique_dir(self.root, ".stage-")
        produced = None
        try:
            produced = _unique_dir(self.root, ".tmp-")
            bundles = staging / "bundles"
            ensure_dir(bundles)
            for job in chunk:
                target = bundles / job["source"].name
                try:
                    os.link(job["source"], target)
                except OSError:
                    size = job["source"].stat().st_size
                    with self._lock:
                        self.stats["stage_copied"] += 1
                        self.stats["stage_copied_bytes"] += size
                    self._log(
                        "hardlink fallback copied staged bundle "
                        f"{job['source'].name} ({size:,} bytes)"
                    )
                    shutil.copy2(job["source"], target)
            filter_ids = None
            if any(job.get("filter_ids") for job in chunk):
                filter_ids = sorted(
                    {i for job in chunk for i in job.get("filter_ids", [])},
                    key=lambda v: (len(v), v),
                )
            self._run(
                self._command(
                    bundles,
                    produced,
                    _batched_options(
                        _supported_only_options(options), filter_ids
                    ),
                ),
                log=chunk[0].get("log"),
            )
            splits, failures = _split_batch(produced, chunk)
            identified = {}
            try:
                for job, source, folder, missing in splits:
                    entry = self._store(job["key"], folder)
                    self._record_materialise(
                        _materialise(
                            entry,
                            job["destination"],
                            job.get("materialise", "link"),
                        )
                    )
                    identified[job["destination"]] = source
            finally:
                for _, _, folder, _ in splits:
                    shutil.rmtree(folder, ignore_errors=True)
            return identified, failures
        finally:
            shutil.rmtree(staging, ignore_errors=True)
            if produced is not None:
                shutil.rmtree(produced, ignore_errors=True)


class _BatchSplitError(Exception):
    pass


def _single_source(folder):
    assets = Path(folder) / "assets.xml"
    if not assets.is_file():
        return None
    try:
        sources = {
            Path(e.findtext("Source") or "").name
            for e in ET.parse(assets).getroot()
        }
    except ET.ParseError:
        return None
    return sources.pop() if len(sources) == 1 else None


def _source_folder(produced, job, source):
    """Locate one serialized source's folder in a batched export.

    AssetStudio's ``-g fileName`` grouping writes
    ``<input file name>_export/<source>/...``.  Accept that, the flat
    ``<source>/...`` and ``<source>_export/...`` shapes, and finally any
    single directory named exactly ``source`` below the output (a
    CAB-named directory identifies its source unambiguously; more than
    one match is not trusted).  Returns None when nothing matches.
    """
    candidates = [
        produced / (job["source"].name + "_export") / source,
        produced / source,
        produced / (source + "_export"),
    ]
    for candidate in candidates:
        if candidate.is_dir():
            return candidate
    matches = []
    for folder, subdirs, _files in os.walk(produced):
        if source in subdirs:
            matches.append(Path(folder) / source)
    return matches[0] if len(matches) == 1 else None


def _layout_summary(produced):
    """Bounded top-level listing, so a layout change is diagnosable
    from the import log alone instead of a bare 'folder missing'."""
    try:
        names = sorted(p.name for p in produced.iterdir())
    except OSError:
        return "unreadable output folder"
    shown = ", ".join(names[:8])
    if len(names) > 8:
        shown += f", ... ({len(names)} entries)"
    return shown or "empty output folder"


def _split_batch(produced, chunk):
    """Split one batched export into per-bundle folders.

    Returns ``(splits, failures)``: splits are ``(job, source, folder,
    missing)`` for jobs that map to exactly one serialized source via
    their prefab container (or a known ``source_name``) with a present,
    non-empty export folder; failures are ``(job, reason)`` for the rest,
    which the caller re-exports per bundle.  A split missing listed
    assets is a per-job failure, so the caller verifies it with a
    single-bundle export instead of caching a partial batched result.
    Raises _BatchSplitError only when nothing
    can be trusted: no/unparseable assets.xml, an asset without a
    source, or duplicate prefab stems in the chunk.
    """
    assets = produced / "assets.xml"
    if not assets.is_file():
        raise _BatchSplitError("batched export has no assets.xml")
    try:
        root = ET.parse(assets).getroot()
    except ET.ParseError as error:
        raise _BatchSplitError("unparseable batched assets.xml") from error
    by_source = {}
    for entry in root:
        source = Path(entry.findtext("Source") or "").name
        if not source:
            raise _BatchSplitError("asset without a source")
        by_source.setdefault(source, []).append(entry)
    stems = {}
    for job in chunk:
        stem = (job.get("stem") or job["source"].name.split(".prefab_")[0]).lower()
        if stem in stems:
            raise _BatchSplitError("duplicate prefab stem in batch: " + stem)
        stems[stem] = job
    claimed = {}
    ambiguous = {}
    unmapped = []
    known = {
        job["source_name"]: job
        for job in chunk
        if job.get("source_name") in by_source
    }
    for source, entries in by_source.items():
        if source in known:
            owners = {
                next(s for s, j in stems.items() if j is known[source])
            }
        else:
            owners = set()
            for entry in entries:
                container = (entry.findtext("Container") or "").replace(
                    "\\", "/"
                )
                stem = prefab_stem(container)
                if stem in stems:
                    owners.add(stem)
        if len(owners) != 1:
            unmapped.append(
                f"source {source} maps to {len(owners)} batch jobs"
            )
            continue
        stem = owners.pop()
        if stem in claimed or stem in ambiguous:
            ambiguous[stem] = "two sources claim prefab " + stem
            claimed.pop(stem, None)
            continue
        claimed[stem] = source
    splits = []
    failures = []
    for stem, job in stems.items():
        if stem in ambiguous:
            failures.append((job, ambiguous[stem]))
            continue
        if stem not in claimed:
            reason = "batch is missing this prefab source"
            if unmapped:
                reason += "; unmapped: " + "; ".join(unmapped)
            failures.append((job, reason))
            continue
        source = claimed[stem]
        exported = _source_folder(produced, job, source)
        entries = by_source[source]
        if job.get("filter_ids"):
            wanted = set(job["filter_ids"])
            entries = [e for e in entries if e.findtext("PathID") in wanted]
        if exported is None:
            failures.append(
                (
                    job,
                    f"export folder for source {source} is missing"
                    f" (batched output contains: {_layout_summary(produced)})",
                )
            )
            continue
        wanted_stems = set()
        if job.get("filter_ids"):
            for entry in entries:
                wanted_stems.update(
                    asset_file_stems(
                        entry.findtext("Name"), entry.findtext("PathID")
                    )
                )
        folder = _unique_dir(produced.parent, ".split-")
        for path in sorted(exported.rglob("*")):
            if path.is_file():
                if job.get("filter_ids") and path.stem not in wanted_stems:
                    # The union filter may have exported same-PathID
                    # assets from this source for another job; keep
                    # only this job's subset.
                    continue
                target = folder / path.relative_to(exported)
                ensure_dir(target.parent, parents=True, exist_ok=True)
                try:
                    os.link(path, target)
                except OSError:
                    shutil.copy2(path, target)
        present = {p.stem for p in folder.rglob("*") if p.is_file()}
        # A type-filtered dump lists assets it did not export
        # (GameObjects under a monoBehaviour filter); only listed
        # assets of a requested kind must have an exported file.
        requested = _asset_types(job.get("options") or [])
        exported_kinds = (
            None
            if not requested or "all" in requested
            else {
                _ASSET_KIND_NAMES.get(value, value[:1].upper() + value[1:])
                for value in requested
                if value in SUPPORTED_ASSET_TYPES
            }
        )
        missing_entries = [
            entry
            for entry in entries
            if (exported_kinds is None or entry.findtext("Type") in exported_kinds)
            and not any(
                stem in present
                for stem in asset_file_stems(
                    entry.findtext("Name"), entry.findtext("PathID")
                )
            )
        ]
        if missing_entries:
            by_type = {}
            for entry in missing_entries:
                kind = entry.findtext("Type") or "unknown"
                by_type[kind] = by_type.get(kind, 0) + 1
            breakdown = ", ".join(
                f"{kind}: {count}"
                for kind, count in sorted(
                    by_type.items(), key=lambda item: (-item[1], item[0])
                )
            )
            shutil.rmtree(folder, ignore_errors=True)
            failures.append(
                (
                    job,
                    f"{len(missing_entries)}/{len(entries)} listed "
                    f"asset(s) had no exported file ({breakdown})",
                )
            )
            continue
        missing = 0
        document = ET.Element(root.tag, root.attrib)
        for entry in entries:
            document.append(entry)
        ET.ElementTree(document).write(
            folder / "assets.xml", encoding="utf-8", xml_declaration=True
        )
        splits.append((job, source, folder, missing))
    return splits, failures
