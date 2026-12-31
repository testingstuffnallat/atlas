"""Format-v2 dataset layout, status, publish and delete.

Layout::

    manifest.json                 identity only, format_version 2
    sections/<key>/               one published section's files
    sections/<key>/section.json   its manifest (the commit record)
    map-artifacts/                modular terrain artifacts
    <flat files>                  composed runtime view (hardlinks)

The flat files are a composed view of the section folders, rebuilt
from section manifests; they are never authoritative.  Old (v1)
datasets are incompatible: they are left untouched until a v2 import
succeeds, and status reports every section as Stale.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import time
import uuid
from pathlib import Path

FORMAT_VERSION = 2

# OS metadata dropped into folders by Finder/Explorer. It is never
# imported data: staging validation must not fail on it, and it must
# not be published or counted in section hashes.
OS_METADATA_NAMES = frozenset({
    ".ds_store", ".localized", "icon\r", ".fseventsd",
    ".spotlight-v100", ".trashes", ".temporaryitems", "thumbs.db",
    "ehthumbs.db", "desktop.ini", "$recycle.bin",
    "system volume information",
})


def _is_os_metadata(path: Path) -> bool:
    return path.name.lower() in OS_METADATA_NAMES or path.name.startswith("._")


def _strip_os_metadata(folder: Path) -> None:
    for path in sorted(folder.rglob("*"), reverse=True):
        if _is_os_metadata(path):
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path, ignore_errors=True)
            else:
                path.unlink(missing_ok=True)

def replace_with_retry(source, target) -> None:
    """os.replace with a bounded retry: on Windows a rename can
    transiently fail with PermissionError while antivirus or an
    open handle holds the target. Rollback semantics in callers
    are unchanged; the final failure still raises."""
    for attempt in range(10):
        try:
            os.replace(source, target)
            return
        except PermissionError:
            if attempt == 9:
                raise
            time.sleep(0.2 * (attempt + 1))



def _read_json(path: Path) -> dict | None:
    try:
        value = json.loads(path.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError):
        return None
    return value if isinstance(value, dict) else None


def _write_json_atomic(path: Path, value: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + f".tmp-{uuid.uuid4().hex}")
    with temporary.open("w", encoding="utf-8") as handle:
        handle.write(json.dumps(value, indent=2) + "\n")
        handle.flush()
        os.fsync(handle.fileno())
    replace_with_retry(temporary, path)


def gate(root: Path, game_id: str) -> str:
    """missing | legacy | ready | repair | future"""
    root = Path(root)
    manifest = _read_json(root / "manifest.json")
    if manifest is None:
        if (root / "manifest.json").exists():
            return "repair"
        # A folder with old flat data but no manifest is still an
        # old import, not an empty one.
        if any(root.glob("*.json")) or (root / "metadata.json").exists():
            return "legacy"
        return "missing"
    version = manifest.get("format_version")
    if version is None:
        return "legacy"
    if not isinstance(version, int):
        return "repair"
    if version > FORMAT_VERSION:
        return "future"
    if version != FORMAT_VERSION:
        return "legacy"
    if manifest.get("game_id") != game_id:
        return "repair"
    return "ready"


def root_manifest(root: Path) -> dict:
    return _read_json(Path(root) / "manifest.json") or {}


def ensure_root_manifest(
    root: Path,
    game_id: str,
    source_fingerprint: str,
    source_game: str | None = None,
    *,
    update_source: bool = True,
) -> dict:
    root = Path(root)
    existing = root_manifest(root)
    manifest = {
        "format_version": FORMAT_VERSION,
        "game_id": game_id,
        "dataset_id": existing.get("dataset_id") or uuid.uuid4().hex,
        # Before a publish succeeds, preserve the existing source:
        # a failed reimport from another install must not make every
        # untouched section look stale. New datasets take the given
        # fingerprint because there is no previous source to keep.
        "source_fingerprint": (
            source_fingerprint
            if update_source or not existing.get("source_fingerprint")
            else existing["source_fingerprint"]
        ),
        "created_unix": existing.get("created_unix") or int(time.time()),
        # Prefills Basic Setup and resolves the game icon.
        "source_game": source_game or existing.get("source_game"),
    }
    _write_json_atomic(root / "manifest.json", manifest)
    return manifest


def section_dir(root: Path, key: str) -> Path:
    return Path(root) / "sections" / key


def section_manifest(root: Path, key: str) -> dict | None:
    return _read_json(section_dir(root, key) / "section.json")


def _file_facts(folder: Path, names: list[str]) -> list[dict]:
    facts = []
    for name in names:
        path = folder / name
        if path.is_dir():
            total = 0
            count = 0
            digest = hashlib.sha256()
            for child in sorted(
                    p for p in path.rglob("*")
                    if p.is_file() and not _is_os_metadata(p)
                ):
                data = child.read_bytes()
                total += len(data)
                count += 1
                digest.update(str(child.relative_to(path)).encode())
                digest.update(data)
            facts.append(
                {
                    "path": name,
                    "bytes": total,
                    "files": count,
                    "sha256": digest.hexdigest(),
                }
            )
        elif path.is_file():
            data = path.read_bytes()
            facts.append(
                {
                    "path": name,
                    "bytes": len(data),
                    "files": 1,
                    "sha256": hashlib.sha256(data).hexdigest(),
                }
            )
        else:
            raise ValueError(f"Section output is missing: {name}")
        if facts[-1]["bytes"] <= 0 and facts[-1]["files"] == 0:
            raise ValueError(f"Section output is empty: {name}")
    return facts


def publish_section(
    root: Path,
    section: dict,
    staging: Path,
    *,
    game_id: str,
    source_fingerprint: str,
    script_id: str,
    fingerprint: str,
) -> dict:
    """Atomically replace one section folder and its manifest.

    The staging folder must contain exactly the section's owned
    files.  The rename swap keeps either the old or the new section,
    never a blend; the manifest is written inside staging before the
    swap so a published folder always carries its commit record.
    """
    root = Path(root)
    staging = Path(staging)
    _strip_os_metadata(staging)
    present = {path.name for path in staging.iterdir() if path.name != "section.json"}
    if present != set(section["files"]):
        raise ValueError(
            f"Section staging must contain exactly {sorted(section['files'])}; found {sorted(present)}"
        )
    facts = _file_facts(staging, section["files"])
    manifest = {
        "format_version": FORMAT_VERSION,
        "section": section["key"],
        "game_id": game_id,
        "generation": uuid.uuid4().hex,
        "script": script_id,
        "fingerprint": fingerprint,
        "source_fingerprint": source_fingerprint,
        "files": facts,
        "bytes": sum(fact["bytes"] for fact in facts),
        "completed_unix": int(time.time()),
    }
    _write_json_atomic(staging / "section.json", manifest)
    destination = section_dir(root, section["key"])
    destination.parent.mkdir(parents=True, exist_ok=True)
    backup = destination.with_name(destination.name + f".old-{uuid.uuid4().hex}")
    had_previous = destination.exists()
    if had_previous:
        replace_with_retry(destination, backup)
    try:
        replace_with_retry(staging, destination)
    except BaseException:
        if had_previous and backup.exists() and not destination.exists():
            replace_with_retry(backup, destination)
        raise
    if backup.exists():
        shutil.rmtree(backup, ignore_errors=True)
    return manifest


def delete_sections(root: Path, keys: list[str], registry) -> None:
    """Delete sections as one locked, index-consistent operation."""
    root = Path(root)
    moved: list[tuple[Path, Path]] = []
    try:
        for key in keys:
            folder = section_dir(root, key)
            if not folder.exists():
                continue
            trash = folder.with_name(folder.name + f".delete-{uuid.uuid4().hex}")
            replace_with_retry(folder, trash)
            moved.append((folder, trash))
        compose_view(root, registry)
    except BaseException:
        for folder, trash in reversed(moved):
            if trash.exists() and not folder.exists():
                replace_with_retry(trash, folder)
        raise
    for _folder, trash in moved:
        shutil.rmtree(trash, ignore_errors=True)


def _link_or_copy(source: Path, destination: Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    try:
        os.link(source, destination)
    except OSError:
        shutil.copy2(source, destination)


def _valid_section_manifest(root: Path, section: dict, manifest: dict | None) -> bool:
    """Whether a section folder may contribute to the flat view.

    The manifest is the commit record, so identity, game, exact
    owned-file list, sizes, file counts and hashes must all agree
    with the folder. Anything else contributes nothing rather than
    presenting partial or mismatched data as imported.
    """
    if manifest is None:
        return False
    root_game = root_manifest(root).get("game_id")
    if (
        manifest.get("format_version") != FORMAT_VERSION
        or manifest.get("section") != section["key"]
        or not root_game
        or manifest.get("game_id") != root_game
    ):
        return False
    facts = manifest.get("files")
    if not isinstance(facts, list) or len(facts) != len(section["files"]):
        return False
    recorded = {}
    for fact in facts:
        if not isinstance(fact, dict) or fact.get("path") in recorded:
            return False
        recorded[fact.get("path")] = fact
    if set(recorded) != set(section["files"]):
        return False
    if manifest.get("bytes") != sum(
        fact.get("bytes", -1) for fact in facts if isinstance(fact, dict)
    ):
        return False
    folder = section_dir(root, section["key"])
    try:
        current = {fact["path"]: fact for fact in _file_facts(folder, section["files"])}
    except (OSError, ValueError):
        return False
    return all(
        current[name]["bytes"] == recorded[name].get("bytes")
        and current[name]["files"] == recorded[name].get("files")
        and current[name]["sha256"] == recorded[name].get("sha256")
        for name in section["files"]
    )


def _remove_path(path: Path) -> None:
    if path.is_dir() and not path.is_symlink():
        shutil.rmtree(path)
    elif path.exists() or path.is_symlink():
        path.unlink()


def compose_view(root: Path, registry) -> None:
    """Rebuild the flat runtime view from section folders.

    Only files owned by registry sections are touched; map artifacts
    and personal state are left alone.  A section without a valid
    manifest contributes nothing, so stale or partial data is never
    presented as available through the flat view.

    Replacement is transactional at the flat-view level: every
    existing owned destination is first renamed into a backup
    folder, new destinations are linked in, and any failure removes
    the new destinations and restores the backups. File/directory
    type changes therefore cannot leave a half-composed view.
    """
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    plan: list[tuple[Path, Path | None]] = []
    seen: set[str] = set()
    for section in registry.data["sections"]:
        folder = section_dir(root, section["key"])
        valid = _valid_section_manifest(
            root, section, section_manifest(root, section["key"])
        )
        for name in section["files"]:
            if name in seen:
                raise ValueError(f"Import sections both own {name}")
            seen.add(name)
            plan.append((root / name, folder / name if valid else None))

    backup_root = root / f".compose-backup-{uuid.uuid4().hex}"
    backups: list[tuple[Path, Path]] = []
    created: list[Path] = []
    try:
        for destination, _source in plan:
            if destination.exists() or destination.is_symlink():
                backup = backup_root / destination.name
                backup.parent.mkdir(parents=True, exist_ok=True)
                replace_with_retry(destination, backup)
                backups.append((destination, backup))
        for destination, source in plan:
            if source is None:
                continue
            created.append(destination)
            if source.is_dir() and not source.is_symlink():
                destination.mkdir(parents=True)
                for child in sorted(p for p in source.rglob("*") if p.is_file()):
                    _link_or_copy(child, destination / child.relative_to(source))
            else:
                _link_or_copy(source, destination)
    except BaseException:
        for destination in reversed(created):
            try:
                _remove_path(destination)
            except OSError:
                pass
        for destination, backup in reversed(backups):
            try:
                if destination.exists() or destination.is_symlink():
                    _remove_path(destination)
                if backup.exists() or backup.is_symlink():
                    replace_with_retry(backup, destination)
            except OSError:
                pass
        raise
    finally:
        if backup_root.exists():
            shutil.rmtree(backup_root, ignore_errors=True)


def section_status(
    root: Path,
    section: dict,
    *,
    game_id: str,
    source_fingerprint: str | None,
    failures: dict | None = None,
) -> dict:
    """One status derivation for Basic, Advanced and Import Data."""
    root = Path(root)
    key = section["key"]
    state = gate(root, game_id)
    if state == "legacy":
        # Old data may exist flat; it is incompatible, never Imported.
        present = any((root / name).exists() for name in section["files"])
        return {
            "key": key,
            "status": "stale" if present else "not-imported",
            "bytes": 0,
            "reason": "legacy-format" if present else None,
        }
    if state != "ready":
        return {"key": key, "status": "not-imported", "bytes": 0, "reason": state}
    manifest = section_manifest(root, key)
    folder = section_dir(root, key)
    failure = (failures or {}).get(key)
    if manifest is None:
        present = any((folder / name).exists() for name in section["files"])
        if failure:
            return {"key": key, "status": "failed", "bytes": 0, "reason": failure.get("message")}
        return {
            "key": key,
            "status": "partial" if present else "not-imported",
            "bytes": 0,
            "reason": "missing-manifest" if present else None,
        }
    if failure and failure.get("failed_at_unix", 0) >= manifest.get(
        "completed_unix", 0
    ):
        return {
            "key": key,
            "status": "failed",
            "bytes": manifest.get("bytes", 0),
            "reason": failure.get("message"),
            "generation": manifest.get("generation"),
        }
    missing = []
    mismatched = []
    recorded = {fact["path"]: fact for fact in manifest.get("files", [])}
    for name in section["files"]:
        path = folder / name
        if not path.exists():
            missing.append(name)
            continue
        fact = recorded.get(name)
        if fact is not None:
            try:
                current = _file_facts(folder, [name])[0]
            except (OSError, ValueError):
                mismatched.append(name)
            else:
                if current["bytes"] != fact.get("bytes") or current["files"] != fact.get("files") or current["sha256"] != fact.get("sha256"):
                    mismatched.append(name)
    if missing:
        return {
            "key": key,
            "status": "partial",
            "bytes": manifest.get("bytes", 0),
            "reason": "missing-output",
            "generation": manifest.get("generation"),
        }
    if mismatched:
        return {
            "key": key,
            "status": "stale",
            "bytes": manifest.get("bytes", 0),
            "reason": "output-mismatch",
            "generation": manifest.get("generation"),
        }
    expected_fingerprint = (failures or {}).get("__fingerprints__", {}).get(key) if failures else None
    if expected_fingerprint and manifest.get("fingerprint") not in (None, expected_fingerprint):
        return {"key": key, "status": "stale", "bytes": manifest.get("bytes", 0), "reason": "script-updated", "generation": manifest.get("generation")}
    if (
        source_fingerprint
        and manifest.get("source_fingerprint") not in (None, source_fingerprint)
    ):
        return {
            "key": key,
            "status": "stale",
            "bytes": manifest.get("bytes", 0),
            "reason": "game-updated",
            "generation": manifest.get("generation"),
        }
    return {
        "key": key,
        "status": "imported",
        "bytes": manifest.get("bytes", 0),
        "reason": None,
        "generation": manifest.get("generation"),
    }


def all_statuses(root: Path, registry, game_id: str, failures=None, source_fingerprint=None) -> dict:
    manifest = root_manifest(root)
    source = source_fingerprint or manifest.get("source_fingerprint")
    return {
        section["key"]: section_status(
            root,
            section,
            game_id=game_id,
            source_fingerprint=source,
            failures=failures,
        )
        for section in registry.sections_for_game(game_id)
    }
