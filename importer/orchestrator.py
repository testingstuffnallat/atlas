#!/usr/bin/env python3
"""Atlas import orchestrator.

One entry point, one JSON plan.  A plan names exact sections,
artifacts, checkboxes or a Basic preset; the registry expands it to
single-purpose scripts plus named cached intermediates, scheduled as
a DAG with resource caps.  Progress, remaining time and failure
evidence all come from this one system.

Plan shape::

    {"action": "import|reimport|delete|status",
     "game_id": "subnautica|below-zero", "game": path,
     "output": dataset path, "scratch": work path,
     "cancel_file": path, "tools": {...},
     "sections": [...], "artifacts": [{"kind","id"}],
     "intermediates": [intermediate ids, alone or alongside],
     "checkboxes": [...], "basic_preset": "low|standard|ultra",
     "basic_cards": {"crafting": true, ...},
     "verbose": bool, "script_status_file": path,
     "delete_scripts": [script ids, delete action only]}

Every import records per-script status for every node (see the
script-status section below).  Verbose plans additionally emit
detailed job-plan/node-start/node-finish/script-status events;
non-verbose events are unchanged apart from that status file.
"""

from __future__ import annotations

import argparse
import contextlib
import concurrent.futures
import hashlib
import importlib
import json
import os
import re
import shutil
import sys
import threading
import traceback
import time
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
# fs_ops is loaded after HERE joins sys.path below.
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

from lib import dataset  # noqa: E402
from lib.context import ImportCancelled, ImportContext  # noqa: E402
from lib.registry import RESOURCE_CAPS, Registry  # noqa: E402
import fs_ops  # noqa: E402

HERE = fs_ops.normalize_windows_path(HERE)

_started = time.monotonic()


def emit(event: str = "progress", **values) -> None:
    print(json.dumps({"event": event, **values}, default=str), flush=True)


class Progress:
    """Forecast import progress from the remaining DAG schedule.

    Overall progress is elapsed job time divided by elapsed plus
    simulated remaining time. The simulation respects dependencies
    and resource caps, so many short parallel branches finishing
    early cannot make a long terrain/builder tail look half done.
    Counted sub-operations advance a node only through declared
    progress phases; generic counts are detail only.
    """

    def __init__(
        self,
        nodes: list[dict],
        *,
        elapsed_offset: float = 0.0,
        now=None,
    ):
        self.nodes = nodes
        self.by_id = {node["id"]: node for node in nodes}
        self.order = {node["id"]: index for index, node in enumerate(nodes)}
        self.state = {node["id"]: "pending" for node in nodes}
        self.phase_fraction = {node["id"]: {} for node in nodes}
        self.phase_shares = {
            node["id"]: dict(node.get("progress_phases") or {}) for node in nodes
        }
        self.detail = {node["id"]: None for node in nodes}
        self.node_started = {}
        self.node_finished = {}
        self._reported_at = {}
        self._reported_fraction = {}
        self.lock = threading.Lock()
        self._now = now or time.monotonic
        try:
            elapsed_offset = max(0.0, float(elapsed_offset or 0.0))
        except (TypeError, ValueError):
            elapsed_offset = 0.0
        self.started = self._now() - elapsed_offset
        weights = []
        for node in nodes:
            estimate = node.get("estimate") or {}
            weights.append(float(estimate.get("seconds") or 0))
        known = [weight for weight in weights if weight > 0]
        fallback = sorted(known)[len(known) // 2] if known else 60.0
        self.weight = {
            node["id"]: (weights[index] or fallback)
            for index, node in enumerate(nodes)
        }
        self._overall = 0.0

    def node_fraction(self, node_id: str) -> float | None:
        if self.state.get(node_id) == "done":
            return 1.0
        if self.state.get(node_id) == "failed":
            return None
        shares = self.phase_shares.get(node_id) or {}
        reported = self.phase_fraction.get(node_id) or {}
        if not shares or not reported:
            return None
        return min(
            0.99,
            sum(shares[name] * reported.get(name, 0.0) for name in shares),
        )

    def _remaining_duration(self, node_id: str, now: float) -> float:
        state = self.state[node_id]
        if state in ("done", "failed"):
            return 0.0
        estimate = max(0.1, self.weight[node_id])
        if state != "running":
            return estimate
        elapsed = max(0.0, now - self.node_started.get(node_id, now))
        fraction = self.node_fraction(node_id)
        floor = max(2.0, estimate * 0.05)
        if elapsed > estimate:
            floor += min(30.0, (elapsed - estimate) * 0.25)
        candidates = [estimate - elapsed, floor]
        if fraction is not None:
            candidates.append(estimate * (1.0 - fraction))
        return max(candidates)

    def _simulate_remaining(self, now: float) -> tuple[float, dict[str, float]]:
        unfinished = {
            node["id"]
            for node in self.nodes
            if self.state[node["id"]] not in ("done", "failed")
        }
        if not unfinished:
            return 0.0, {}
        # A node whose dependency failed will terminate as
        # dependency-failed when scheduled; it does not add a
        # forecast tail. Independent branches still do.
        doomed = set()
        changed = True
        while changed:
            changed = False
            for node_id in unfinished - doomed:
                if any(
                    self.state.get(dep) == "failed" or dep in doomed
                    for dep in self.by_id[node_id].get("depends_on", [])
                ):
                    doomed.add(node_id)
                    changed = True
        durations = {
            node_id: (
                0.0 if node_id in doomed else self._remaining_duration(node_id, now)
            )
            for node_id in unfinished
        }
        dependents = {node_id: [] for node_id in unfinished}
        for node_id in unfinished:
            for dep in self.by_id[node_id].get("depends_on", []):
                if dep in dependents:
                    dependents[dep].append(node_id)
        critical: dict[str, float] = {}

        def critical_path(node_id: str, visiting=frozenset()) -> float:
            if node_id in critical:
                return critical[node_id]
            if node_id in visiting:
                return durations[node_id]
            downstream = max(
                (
                    critical_path(child, visiting | {node_id})
                    for child in dependents[node_id]
                ),
                default=0.0,
            )
            critical[node_id] = durations[node_id] + downstream
            return critical[node_id]

        for node_id in unfinished:
            critical_path(node_id)
        completed = {
            node["id"]
            for node in self.nodes
            if self.state[node["id"]] in ("done", "failed")
        }
        finishes: dict[str, float] = {}
        active: list[tuple[float, str, str]] = []
        usage = {name: 0 for name in RESOURCE_CAPS}
        started = set()
        for node_id in unfinished:
            if self.state[node_id] == "running":
                resource = self.by_id[node_id].get("resource") or "cpu"
                if resource not in usage:
                    resource = "cpu"
                finish = durations[node_id]
                finishes[node_id] = finish
                active.append((finish, node_id, resource))
                usage[resource] += 1
                started.add(node_id)
        current_time = 0.0
        while len(completed) < len(self.nodes):
            ready = [
                node_id
                for node_id in unfinished - started
                if all(
                    dep in completed
                    for dep in self.by_id[node_id].get("depends_on", [])
                    if dep in self.by_id
                )
            ]
            ready.sort(
                key=lambda node_id: (-critical[node_id], self.order[node_id])
            )
            progressed = False
            completed_zero = False
            for node_id in ready:
                resource = self.by_id[node_id].get("resource") or "cpu"
                if resource not in usage:
                    resource = "cpu"
                if usage[resource] >= RESOURCE_CAPS[resource]:
                    continue
                finish = current_time + durations[node_id]
                finishes[node_id] = finish
                started.add(node_id)
                progressed = True
                if durations[node_id] <= 0:
                    completed.add(node_id)
                    completed_zero = True
                else:
                    active.append((finish, node_id, resource))
                    usage[resource] += 1
            if len(completed) >= len(self.nodes):
                break
            if completed_zero:
                continue
            if active:
                current_time = min(finish for finish, _, _ in active)
                finishing = [entry for entry in active if entry[0] <= current_time]
                active = [entry for entry in active if entry[0] > current_time]
                for _, node_id, resource in finishing:
                    completed.add(node_id)
                    usage[resource] -= 1
            elif not progressed:
                # Dependency cycle or missing dependency: the scheduler
                # will fail these nodes; do not invent a long ETA.
                for node_id in unfinished - completed:
                    finishes[node_id] = current_time
                    completed.add(node_id)
                break
        return max(finishes.values(), default=0.0), finishes

    def report(
        self,
        node_id: str,
        fraction: float,
        detail: str | None = None,
        phase: str | None = None,
    ) -> None:
        """Counted progress, scoped to a declared phase.

        Generic counts update detail only. A count advances the node
        only when ``phase`` is declared in the registry for that node,
        and then only by that phase's calibrated share. Monotonicity
        is within each phase, so a small early sub-operation cannot
        pin the whole node near complete.
        """
        fraction = max(0.0, min(1.0, fraction))
        with self.lock:
            if self.state.get(node_id) != "running":
                return
            if phase in self.phase_shares.get(node_id, {}):
                previous = self.phase_fraction[node_id].get(phase, 0.0)
                self.phase_fraction[node_id][phase] = max(previous, fraction)
            now = self._now()
            last_at = self._reported_at.get(node_id, 0.0)
            last_fraction = self._reported_fraction.get(node_id, -1.0)
            node_fraction = self.node_fraction(node_id) or 0.0
            if detail:
                self.detail[node_id] = detail
            if node_fraction - last_fraction < 0.01 and now - last_at < 1.0:
                return
            self._reported_at[node_id] = now
            self._reported_fraction[node_id] = node_fraction
        self.emit_progress()

    def update(
        self,
        node_id: str,
        state: str,
        fraction: float | None = None,
        *,
        reset: bool = False,
    ) -> None:
        # ``fraction`` is retained in the call shape for terminal
        # updates; node fraction itself is phase-scoped above.
        del fraction
        with self.lock:
            now = self._now()
            self.state[node_id] = state
            if reset:
                self.phase_fraction[node_id] = {}
                self.detail[node_id] = None
                self._reported_at.pop(node_id, None)
                self._reported_fraction.pop(node_id, None)
                self.node_started.pop(node_id, None)
                self.node_finished.pop(node_id, None)
            if state == "running" and node_id not in self.node_started:
                self.node_started[node_id] = now
            if state in ("done", "failed"):
                self.node_finished[node_id] = now
                self.detail[node_id] = None
        self.emit_progress()

    def node_elapsed(self, node_id: str) -> float | None:
        started = self.node_started.get(node_id)
        if started is None:
            return None
        finished = self.node_finished.get(node_id, self._now())
        return max(0.0, finished - started)

    def emit_progress(self) -> None:
        with self.lock:
            now = self._now()
            elapsed = max(0.0, now - self.started)
            remaining, finishes = self._simulate_remaining(now)
            all_done = bool(self.nodes) and all(
                self.state[node["id"]] == "done" for node in self.nodes
            )
            if all_done:
                overall = 1.0
                remaining = 0.0
            elif elapsed + remaining > 0:
                overall = min(0.99, elapsed / (elapsed + remaining))
            else:
                overall = 0.0
            # Overall never moves backwards when a node overruns
            # its estimate; remaining_seconds still grows honestly.
            overall = max(self._overall, overall)
            self._overall = overall
            running = [
                node for node in self.nodes if self.state[node["id"]] == "running"
            ]
            running.sort(
                key=lambda node: (
                    -finishes.get(node["id"], 0.0),
                    self.order[node["id"]],
                )
            )
            current = None
            if running:
                current = running[0]["label"]
                if len(running) > 1:
                    current += f" + {len(running) - 1} more"
            emit(
                "script-progress",
                script_progress=overall,
                progress=overall,
                remaining_seconds=remaining,
                elapsed_seconds=elapsed,
                forecast_total_seconds=elapsed + remaining,
                current_step=current,
                steps=[
                    {
                        "name": node["label"],
                        "id": node["id"],
                        "state": (
                            "active"
                            if self.state[node["id"]] == "running"
                            else self.state[node["id"]]
                        ),
                        "fraction": self.node_fraction(node["id"]),
                        "detail": self.detail[node["id"]],
                        "elapsed_seconds": self.node_elapsed(node["id"]),
                    }
                    for node in self.nodes
                ],
                footer=current,
            )


def _script_module(script_id: str):
    return importlib.import_module(f"scripts.{script_id}")


def _fingerprint(context: ImportContext, node: dict) -> str:
    """Manifest fingerprint binding source generation to extractor code.

    The code half is the registry code fingerprint (real extractor
    closure, see lib.registry); the source half is the game source
    fingerprint. Either changing makes the published section stale.
    """
    digest = hashlib.sha256()
    digest.update(context.source_fingerprint.encode())
    digest.update(b"\0")
    digest.update(node["id"].encode())
    digest.update(b"\0")
    digest.update(str(node.get("code_fingerprint") or "").encode())
    return digest.hexdigest()


def _runtime_fingerprint(context: ImportContext) -> str:
    """Python/package/helper identity at publish time.

    Recorded in the manifest so a later import can prove what ran;
    status comparison uses the registry code fingerprint (Rust has
    no Python/helper paths to compare against).
    """
    import platform
    import importlib.metadata

    payload = {"python": platform.python_version()}
    for package in ("Pillow", "numpy", "shapely"):
        try:
            payload[package] = importlib.metadata.version(package)
        except importlib.metadata.PackageNotFoundError:
            payload[package] = None
    tools = context.plan.get("tools") or {}
    for key in ("dotnet", "assetstudio", "schema_probe", "terrain_probe", "rasterizers"):
        value = tools.get(key)
        if value:
            path = Path(value)
            try:
                stat = path.stat()
                payload[key] = [path.name, stat.st_size, stat.st_mtime_ns]
            except OSError:
                payload[key] = [path.name, None, None]
    return hashlib.sha256(
        json.dumps(payload, sort_keys=True, default=str).encode()
    ).hexdigest()


def _failure_file(plan: dict, output: Path) -> Path:
    return Path(plan.get("failure_file") or (output.parent / "import-failures.json"))


# Failure-file contract, identical to src/import_failures.rs: a flat
# {key: {message, failed_at_unix}} map, canonical keys
# (map-artifact:grid:<id>, map-artifact:palette,
# map-artifact:mesh-depth:<mesh>:<grid>), messages bounded to 4096
# UTF-8 bytes, updates serialised on .import-failures.lock beside
# the file, and a corrupt file preserved beside the original
# (never silently overwritten) before state starts empty.
MAX_FAILURE_MESSAGE_BYTES = 4096
MAX_FAILURE_FILE_BYTES = 1024 * 1024


def normalize_failure_key(key: str) -> str:
    if key == "map-artifact:palette:palette":
        return "map-artifact:palette"
    if key.startswith("map-artifact:grids:"):
        return "map-artifact:grid:" + key.removeprefix("map-artifact:grids:")
    return key


def artifact_failure_key(entry: dict) -> str:
    kind, identity = entry.get("kind"), entry.get("id")
    if kind == "palette":
        return "map-artifact:palette"
    if kind == "grids":
        return f"map-artifact:grid:{identity}"
    if kind == "mesh-depth":
        grid_id = entry.get("grid_id")
        if not grid_id:
            raise ValueError(
                f"Mesh Depth {identity} requires a Terrain Grid; "
                "no grid was named in the import plan"
            )
        return f"map-artifact:mesh-depth:{identity}:{grid_id}"
    return f"map-artifact:{kind}:{identity}"


concise_failure_message = fs_ops.concise_failure_message


def _bounded_failure_message(message: str) -> str:
    encoded = concise_failure_message(message).encode("utf-8", "replace")
    if len(encoded) <= MAX_FAILURE_MESSAGE_BYTES:
        return encoded.decode("utf-8")
    return encoded[:MAX_FAILURE_MESSAGE_BYTES].decode("utf-8", "ignore")


def _valid_failure_key(key) -> bool:
    return (
        isinstance(key, str)
        and 0 < len(key) <= 128
        and all(ch.isascii() and (ch.isalnum() or ch in "-_:.") for ch in key)
    )


def _parse_failures(raw: bytes) -> dict:
    """Parse the failure file or raise ValueError (corrupt)."""
    if len(raw) > MAX_FAILURE_FILE_BYTES:
        raise ValueError(f"unexpectedly large ({len(raw)} bytes)")
    value = json.loads(raw.decode("utf-8-sig"))
    if not isinstance(value, dict):
        raise ValueError("not a JSON object")
    if "failures" in value or "version" in value:
        version = value.get("version")
        if isinstance(version, int) and not isinstance(version, bool) and version > 1:
            raise ValueError("written by a newer Atlas")
        failures = value.get("failures") or {}
    else:
        failures = value
    if not isinstance(failures, dict):
        raise ValueError("failures is not a JSON object")
    parsed = {}
    for key, failure in failures.items():
        canonical = normalize_failure_key(key) if isinstance(key, str) else key
        if not _valid_failure_key(canonical) or not isinstance(failure, dict):
            raise ValueError("contains invalid failure entries")
        message = failure.get("message")
        failed_at = failure.get("failed_at_unix")
        if (
            not isinstance(message, str)
            or len(message.encode("utf-8")) > MAX_FAILURE_MESSAGE_BYTES
            or not isinstance(failed_at, int)
            or isinstance(failed_at, bool)
            or failed_at < 0
        ):
            raise ValueError("contains invalid failure entries")
        record = {"message": message, "failed_at_unix": failed_at}
        previous = parsed.get(canonical)
        if previous is None or failed_at >= previous["failed_at_unix"]:
            parsed[canonical] = record
    return parsed


def _read_failures(path: Path) -> dict:
    """Read-only parse; a corrupt file fails closed with the same
    sentinel key Rust uses, without moving or rewriting anything."""
    try:
        raw = path.read_bytes()
    except FileNotFoundError:
        return {}
    except OSError as error:
        return {"corrupt-import-failures": {"message": str(error), "failed_at_unix": 0}}
    try:
        return _parse_failures(raw)
    except (ValueError, UnicodeDecodeError) as error:
        return {
            "corrupt-import-failures": {
                "message": f"The failed-import record {path} could not be read ({error}).",
                "failed_at_unix": 0,
            }
        }


def _preserve_corrupt_failures(path: Path, error: Exception) -> Path:
    stamp = int(time.time())
    for suffix in range(100):
        backup = path.with_name(
            path.name + f".corrupt-{stamp}" + (f"-{suffix}" if suffix else "")
        )
        if backup.exists():
            continue
        try:
            os.rename(path, backup)
        except OSError:
            shutil.copyfile(path, backup)
            path.unlink()
        emit(
            "warning",
            message=(
                f"The failed-import record {path} could not be read ({error}). "
                f"It was kept as {backup} and failed-import state starts empty, "
                "so sections that had failed may need reimporting to prove they work."
            ),
        )
        return backup
    raise RuntimeError(f"Could not preserve the corrupt failed-import record {path}")


def _claim_failure_lock(lock_path: Path, expected: str) -> bool:
    claimed = lock_path.with_name(
        lock_path.name + f".claim-{os.getpid()}-{uuid.uuid4().hex}"
    )
    try:
        os.rename(lock_path, claimed)
    except OSError:
        return False
    try:
        owned = claimed.read_text(encoding="utf-8", errors="replace").strip() == expected
    except OSError:
        owned = False
    if owned:
        claimed.unlink(missing_ok=True)
        return True
    if not lock_path.exists():
        try:
            os.rename(claimed, lock_path)
        except OSError:
            pass
    return False


@contextlib.contextmanager
def _sidecar_file_lock(path: Path, lock_name: str, label: str):
    """Exclusive-create sidecar lock with a unique token, removed
    only by its owner; a lock that stayed unchanged for the whole
    10s wait may be claimed.  This is the Rust
    .import-failures.lock protocol, reused for script status."""
    path.parent.mkdir(parents=True, exist_ok=True)
    lock_path = path.parent / lock_name
    token = f"{os.getpid()}-{uuid.uuid4().hex}"
    started = time.monotonic()
    observed = None
    while True:
        try:
            fd = os.open(lock_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        except FileExistsError:
            try:
                current = (
                    lock_path.read_text(encoding="utf-8", errors="replace").strip(),
                    lock_path.stat().st_mtime,
                )
            except OSError:
                current = None
            now = time.monotonic()
            if current is not None:
                if observed is None or observed[0] != current:
                    observed = (current, now)
                elif (
                    now - observed[1] >= 10
                    and time.time() - current[1] >= 10
                    and _claim_failure_lock(lock_path, current[0])
                ):
                    emit(
                        "warning",
                        message=(
                            f"Broke a stale {label} lock at "
                            f"{lock_path} after it stayed unchanged for 10 seconds."
                        ),
                    )
                    continue
            if now - started > 30:
                raise RuntimeError(
                    f"Could not lock the {label} record in "
                    f"{path.parent}: another Atlas process is holding {lock_path}"
                )
            time.sleep(0.025)
            continue
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(token + "\n")
            handle.flush()
            os.fsync(handle.fileno())
        break
    try:
        yield
    finally:
        _claim_failure_lock(lock_path, token)


def _failure_file_lock(path: Path):
    return _sidecar_file_lock(path, ".import-failures.lock", "failed-import")


_failure_lock = threading.Lock()


def _record_failure(plan: dict, output: Path, key: str, message: str | None) -> None:
    with _failure_lock:
        _record_failure_locked(plan, output, key, message)


def _record_failure_locked(plan: dict, output: Path, key: str, message: str | None) -> None:
    path = _failure_file(plan, output)
    key = normalize_failure_key(key)
    if not _valid_failure_key(key):
        raise ValueError(f"Invalid failed-import option key: {key}")
    with _failure_file_lock(path):
        try:
            raw = path.read_bytes()
        except FileNotFoundError:
            failures = {}
        else:
            try:
                failures = _parse_failures(raw)
            except (ValueError, UnicodeDecodeError) as error:
                # Preserve first; if that fails the original stays
                # put and this update refuses to overwrite it.
                _preserve_corrupt_failures(path, error)
                failures = {}
        if message is None:
            failures.pop(key, None)
            # Also drop the legacy un-normalised spellings.
            if key == "map-artifact:palette":
                failures.pop("map-artifact:palette:palette", None)
            if key.startswith("map-artifact:grid:"):
                failures.pop(
                    "map-artifact:grids:" + key.removeprefix("map-artifact:grid:"),
                    None,
                )
        else:
            failures[key] = {
                "failed_at_unix": int(time.time()),
                "message": _bounded_failure_message(message),
            }
        temporary = path.with_name(path.name + f".tmp-{uuid.uuid4().hex}")
        with temporary.open("w", encoding="utf-8") as handle:
            handle.write(json.dumps(failures, indent=2, sort_keys=True) + "\n")
            handle.flush()
            os.fsync(handle.fileno())
        dataset.replace_with_retry(temporary, path)



# ---------------------------------------------------------- script status
#
# Per-script status for every node of every import, merged atomically
# into script_status_file (default: import-script-status.json beside
# the failure file).  Format:
#   {"format_version": 1, "scripts": {script_id: record}}
# where record always carries state/node/kind/section/intermediate/
# bytes/files/started_unix/completed_unix/duration_seconds/
# code_fingerprint/depends_on/external_depends_on/message/detail/
# game_id/source_fingerprint/stale_reason, plus extra evidence
# (label, artifact, resource, estimate, staging/output paths and
# sizes, depends_on_scripts, and a per-node "nodes" map so a script
# that ran as several nodes - two grids, full+mini2 terrain stream -
# keeps every node's record, not just the latest).  States are
# imported/failed/dependency-failed/cancelled/stale/not-imported.
# Recording must never crash an import: a corrupt file is backed up
# beside the original and state starts empty, and any recording
# failure is reported loudly in the log while the import continues.

SCRIPT_STATUS_FORMAT_VERSION = 1
SCRIPT_STATUS_STATES = {
    "imported", "failed", "dependency-failed",
    "cancelled", "stale", "not-imported",
}
MAX_SCRIPT_STATUS_DETAIL_CHARS = 32768
_script_status_lock = threading.Lock()

_ARTIFACT_SCRIPTS = {
    "palette": "extract_palette",
    "grids": "build_grid",
    "mesh": "build_mesh",
    "mapping": "sample_mapping",
    "mesh-depth": "build_mesh_depth",
    "small-caves": "build_small_caves",
}


def _script_status_file(plan: dict, output: Path) -> Path:
    named = plan.get("script_status_file")
    if named:
        return fs_ops.normalize_windows_path(Path(named).expanduser())
    return _failure_file(plan, output).parent / "import-script-status.json"


def _bounded_status_detail(detail) -> str | None:
    if detail is None:
        return None
    text = str(detail)
    if len(text) <= MAX_SCRIPT_STATUS_DETAIL_CHARS:
        return text
    return (
        text[:MAX_SCRIPT_STATUS_DETAIL_CHARS]
        + f"\n[detail truncated at {MAX_SCRIPT_STATUS_DETAIL_CHARS} characters]"
    )


def _measure_path(path) -> tuple[int | None, int, str | None]:
    """(bytes, files, note) for a staging/output path.

    Symlinked directories are never followed.  An unavailable path
    measures (None, 0) with the reason as the note; a partially
    readable tree measures what could be read and says so.
    """
    if path is None:
        return None, 0, "no staging/output path was available to measure"
    path = Path(path)
    try:
        stat = path.lstat()
    except OSError as error:
        return None, 0, f"staging/output {path} could not be measured ({error})"
    if path.is_symlink() or not path.is_dir():
        return stat.st_size, 1, None
    total = 0
    files = 0
    errors = 0
    stack = [path]
    while stack:
        folder = stack.pop()
        try:
            entries = list(os.scandir(folder))
        except OSError:
            errors += 1
            continue
        for entry in entries:
            try:
                if entry.is_dir(follow_symlinks=False):
                    stack.append(Path(entry.path))
                elif entry.is_file(follow_symlinks=False) or entry.is_symlink():
                    total += entry.stat(follow_symlinks=False).st_size
                    files += 1
            except OSError:
                errors += 1
    note = None
    if errors:
        note = f"{errors} entries under {path} could not be measured"
    elif files == 0:
        note = (
            f"{path} is empty; this script's output is retained "
            "elsewhere (build tree/cache) and was not measured"
        )
    return total, files, note


def _node_dependency_scripts(registry: Registry, node_ids) -> list[str]:
    """Resolve plan node ids to the script ids that produce them."""
    scripts: list[str] = []
    for node_id in node_ids or []:
        script_id = None
        if node_id.startswith("intermediate:"):
            intermediate = node_id.removeprefix("intermediate:").split(":")[0]
            row = registry.intermediates.get(intermediate)
            script_id = row["script"] if row else None
        elif node_id.startswith("section:"):
            row = registry.sections.get(node_id.removeprefix("section:"))
            script_id = row["script"] if row else None
        elif node_id.startswith("artifact:"):
            kind = node_id.split(":")[1] if ":" in node_id[9:] else ""
            script_id = _ARTIFACT_SCRIPTS.get(kind)
        elif node_id.startswith("script:"):
            script_id = node_id.removeprefix("script:")
        if script_id and script_id not in scripts:
            scripts.append(script_id)
    return scripts


def _parse_script_status(raw: bytes) -> dict:
    """Parse the script-status file or raise ValueError (corrupt)."""
    value = json.loads(raw.decode("utf-8-sig"))
    if not isinstance(value, dict):
        raise ValueError("not a JSON object")
    version = value.get("format_version")
    if isinstance(version, int) and not isinstance(version, bool) and version > SCRIPT_STATUS_FORMAT_VERSION:
        raise ValueError("written by a newer Atlas")
    scripts = value.get("scripts")
    if not isinstance(scripts, dict):
        raise ValueError("scripts is not a JSON object")
    for script_id, record in scripts.items():
        if not isinstance(script_id, str) or not isinstance(record, dict):
            raise ValueError("contains invalid script status entries")
    return value


def _preserve_corrupt_script_status(path: Path, error: Exception) -> Path:
    stamp = int(time.time())
    for suffix in range(100):
        backup = path.with_name(
            path.name + f".corrupt-{stamp}" + (f"-{suffix}" if suffix else "")
        )
        if backup.exists():
            continue
        try:
            os.rename(path, backup)
        except OSError:
            shutil.copyfile(path, backup)
            path.unlink()
        message = (
            f"WARNING: the script-status record {path} could not be read "
            f"({error}). It was kept as {backup} and script-status state "
            "starts empty; the import itself continues."
        )
        print(message, flush=True)
        emit("warning", message=message)
        return backup
    raise RuntimeError(f"Could not preserve the corrupt script-status record {path}")


def _merge_script_status(path: Path, records: list[dict]) -> dict:
    """Atomically merge records into the status file; returns the
    merged document.  Caller holds _script_status_lock; the sidecar
    lock serialises against other Atlas processes."""
    with _sidecar_file_lock(
        path, ".import-script-status.lock", "script-status"
    ):
        try:
            raw = path.read_bytes()
        except FileNotFoundError:
            document = {"format_version": SCRIPT_STATUS_FORMAT_VERSION, "scripts": {}}
        else:
            try:
                document = _parse_script_status(raw)
            except (ValueError, UnicodeDecodeError) as error:
                _preserve_corrupt_script_status(path, error)
                document = {
                    "format_version": SCRIPT_STATUS_FORMAT_VERSION,
                    "scripts": {},
                }
        document["format_version"] = SCRIPT_STATUS_FORMAT_VERSION
        scripts = document.setdefault("scripts", {})
        for record in records:
            script_id = record["script"]
            previous = scripts.get(script_id) or {}
            nodes = dict(previous.get("nodes") or {})
            node_key = record.get("node") or script_id
            if record.get("_update_all_nodes"):
                # Delete/stale marking applies to every recorded
                # instance of the script, not only the latest node.
                for key, entry in list(nodes.items()):
                    if isinstance(entry, dict):
                        nodes[key] = {
                            **entry,
                            "state": record["state"],
                            "message": record["message"],
                            "detail": record.get("detail"),
                            "stale_reason": record.get("stale_reason"),
                            "updated_unix": record.get("updated_unix"),
                        }
            merged = {**record, "nodes": nodes}
            merged.pop("_update_all_nodes", None)
            nodes[node_key] = {
                key: value for key, value in merged.items() if key != "nodes"
            }
            scripts[script_id] = merged
        temporary = path.with_name(path.name + f".tmp-{uuid.uuid4().hex}")
        try:
            with temporary.open("w", encoding="utf-8") as handle:
                handle.write(json.dumps(document, indent=2, sort_keys=True) + "\n")
                handle.flush()
                os.fsync(handle.fileno())
            dataset.replace_with_retry(temporary, path)
        finally:
            temporary.unlink(missing_ok=True)
        return document


def _record_script_status(
    plan: dict,
    output: Path,
    records: list[dict],
    *,
    emit_events: bool = False,
) -> Path | None:
    """Merge records into the script-status file, never raising.

    A recording failure (corrupt file that cannot be preserved,
    unwritable path, held lock) is reported loudly and the import
    or delete that produced the records continues.
    """
    if not records:
        return None
    path = _script_status_file(plan, output)
    try:
        with _script_status_lock:
            _merge_script_status(path, records)
    except Exception as error:  # noqa: BLE001 - status must not crash import
        message = (
            f"WARNING: could not record script status in {path}: {error}. "
            "The import/delete itself continues; per-script status may be stale."
        )
        print(message, flush=True)
        emit("warning", message=message)
        return None
    if emit_events:
        for record in records:
            emit(
                "script-status",
                script=record["script"],
                node=record.get("node"),
                state=record["state"],
                status=record["state"],
                script_status_file=str(path),
                record={k: v for k, v in record.items()
                        if not k.startswith("_")},
                message=(
                    f"Script status: {record['script']} "
                    f"({record.get('node') or 'no node'}) is {record['state']}"
                ),
            )
    return path


def _read_script_status(plan: dict, output: Path) -> dict:
    """Best-effort read for delete marking; corrupt reads as empty
    here and the merge that follows preserves the corrupt file."""
    path = _script_status_file(plan, output)
    try:
        return _parse_script_status(path.read_bytes()).get("scripts") or {}
    except (OSError, ValueError, UnicodeDecodeError):
        return {}


def _script_dependencies(registry: Registry) -> dict[str, set[str]]:
    """Script -> scripts it depends on, from registry inputs,
    section requires and artifact dependencies.

    Artifact edges mirror script_plan: a grid is never published
    without Small Caves, mapping joins its mesh and palette, and
    Mesh Depth joins its mesh and grid.
    """
    dependencies: dict[str, set[str]] = {}
    for script_id, script in registry.scripts.items():
        deps: set[str] = set()
        for intermediate_id in script.get("inputs") or []:
            row = registry.intermediates.get(intermediate_id)
            if row:
                deps.add(row["script"])
        if script["kind"] == "section":
            section = registry.sections[script["section"]]
            for required in section.get("requires") or []:
                deps.add(registry.sections[required]["script"])
        dependencies[script_id] = deps
    dependencies["build_grid"].add("build_small_caves")
    dependencies["sample_mapping"].update({"build_mesh", "extract_palette"})
    dependencies["build_mesh_depth"].update({"build_mesh", "build_grid"})
    for script_id, deps in dependencies.items():
        deps.discard(script_id)
    return dependencies


def _transitive_dependents(
    registry: Registry, script_ids
) -> list[str]:
    """Every script that transitively depends on any of script_ids,
    in registry order, excluding the named scripts themselves."""
    dependencies = _script_dependencies(registry)
    dependents: dict[str, set[str]] = {key: set() for key in dependencies}
    for script_id, deps in dependencies.items():
        for dependency in deps:
            dependents.setdefault(dependency, set()).add(script_id)
    seen = set(script_ids)
    queue = list(script_ids)
    found: set[str] = set()
    while queue:
        current = queue.pop()
        for dependent in dependents.get(current, ()):
            if dependent in seen:
                continue
            seen.add(dependent)
            found.add(dependent)
            queue.append(dependent)
    return [key for key in registry.scripts if key in found]


def _synthesized_status_record(
    registry: Registry,
    script_id: str,
    state: str,
    *,
    game_id: str,
    message: str,
    detail: str | None = None,
    stale_reason: str | None = None,
    source_fingerprint: str | None = None,
) -> dict:
    """Status record for a script that did not run in this job
    (delete/stale marking with no previous record to preserve)."""
    script = registry.scripts[script_id]
    section = script.get("section")
    intermediate = script.get("intermediate")
    if section:
        node = f"section:{section}"
        label = registry.sections[section]["label"]
    elif intermediate:
        node = f"intermediate:{intermediate}"
        label = registry.intermediates[intermediate]["label"]
    else:
        node = None
        label = script.get("purpose")
    depends_on = [
        f"intermediate:{name}" for name in script.get("inputs") or []
    ]
    if section:
        depends_on += [
            f"section:{name}"
            for name in registry.sections[section].get("requires") or []
        ]
    depends_on_scripts = sorted(_script_dependencies(registry)[script_id])
    for dependency in depends_on_scripts:
        if dependency not in _node_dependency_scripts(registry, depends_on):
            depends_on.append(f"script:{dependency}")
    now = time.time()
    return {
        "script": script_id,
        "state": state,
        "node": node,
        "kind": script["kind"],
        "section": section,
        "intermediate": intermediate,
        "artifact": None,
        "label": label,
        "resource": script.get("resource"),
        "estimate": script.get("estimate"),
        "bytes": None,
        "files": 0,
        "started_unix": None,
        "completed_unix": now,
        "duration_seconds": 0.0,
        "updated_unix": now,
        "code_fingerprint": registry.code_fingerprint(script_id),
        "depends_on": depends_on,
        "external_depends_on": [],
        "depends_on_scripts": depends_on_scripts,
        "external_depends_on_scripts": [],
        "message": message,
        "detail": _bounded_status_detail(
            detail
            or "No previous script-status record existed; bytes/files "
            "were not measured because the script did not run."
        ),
        "game_id": game_id,
        "source_fingerprint": source_fingerprint,
        "stale_reason": stale_reason,
        "staging_path": None,
        "output_path": None,
        "staging_bytes": None,
        "staging_files": 0,
        "output_bytes": None,
        "output_files": 0,
    }


def _artifact_file_sha(folder: Path, relative: str, label: str) -> str:
    doc = None
    try:
        doc = json.loads((folder / "artifact.json").read_text(encoding="utf-8-sig"))
    except (OSError, ValueError):
        doc = None
    for item in (doc or {}).get("files") or []:
        if item.get("path") == relative and isinstance(item.get("sha256"), str):
            return item["sha256"]
    raise ValueError(
        f"Mesh Depth requires the published {label} artifact manifest "
        f"hash for {relative}; reimport the {label} first"
    )


def _artifact_destination(output: Path, entry: dict) -> Path:
    kind, identity = entry["kind"], entry["id"]
    base = Path(output) / "map-artifacts"
    if kind == "palette":
        return base / "palette"
    if kind == "grids":
        return base / "grids" / identity
    if kind == "mesh":
        return base / "meshes" / identity
    if kind == "mapping":
        return base / "mappings" / identity
    if kind == "mesh-depth":
        return base / "mesh-depth" / f"{identity}--{entry['grid_id']}"
    raise ValueError(f"Unknown artifact kind {kind}")


def _publish_artifact(context: ImportContext, node: dict, staging: Path) -> None:
    import map_artifacts

    entry = node["artifact"]
    map_artifacts.validate_artifact_entry(entry, context.game_id)
    kind, identity = entry["kind"], entry["id"]
    base = context.output / "map-artifacts"
    destination = _artifact_destination(context.output, entry)
    destination.parent.mkdir(parents=True, exist_ok=True)
    if staging.resolve() == destination.resolve():
        raise ValueError(f"Artifact {kind}:{identity} staging is its destination")
    if not context.source_fingerprint:
        # Mesh Depth alone may not have created the importer yet;
        # the manifest must still carry the real source identity.
        _ = context.importer
    extra = None
    if kind == "mesh-depth":
        extra = {
            "mesh_terrain_sha256": _artifact_file_sha(
                base / "meshes" / identity, "mesh3d/terrain.bin", "Terrain Mesh"
            ),
            "grid_depth_sha256": _artifact_file_sha(
                base / "grids" / entry["grid_id"], "depth-surface.bin", "Terrain Grid"
            ),
        }
    map_artifacts.describe(
        staging,
        kind,
        identity,
        entry.get("grid_id"),
        fingerprint=context.source_fingerprint,
        game_id=context.game_id,
        extra=extra,
        code_fingerprint=node.get("code_fingerprint"),
    )
    # Staging is validated as a whole (manifest identity, file
    # list, required content) before anything is swapped in.
    map_artifacts.validate_artifact_manifest(
        staging,
        kind,
        identity,
        entry.get("grid_id"),
        game_id=context.game_id,
        fingerprint=context.source_fingerprint,
        code_fingerprint=node.get("code_fingerprint"),
    )
    backup = destination.with_name(destination.name + f".old-{uuid.uuid4().hex}")
    had_previous = destination.exists()
    if had_previous:
        dataset.replace_with_retry(destination, backup)
    try:
        dataset.replace_with_retry(staging, destination)
    except BaseException:
        if had_previous and backup.exists() and not destination.exists():
            dataset.replace_with_retry(backup, destination)
        raise
    if backup.exists():
        shutil.rmtree(backup, ignore_errors=True)


def _add_optional_context_dependencies(nodes: list[dict], selected_sections: set[str]) -> None:
    """Join context intermediates after selected section outputs.

    Optional context must never create a cycle: several sections
    already depend on the intermediate that would join their output
    (world/item-data feed prefab-data, which world itself needs).
    Those edges are skipped; the intermediate reads the evidence it
    can prove instead of deadlocking the whole plan.
    """
    optional_context_sections = {
        "details-context": [
            "world", "item-data", "sites", "recipes",
            "event-entries", "encyclopedia-entries",
        ],
        "planning-context": ["sites", "event-entries", "world"],
        "builder-census": ["icons", "event-entries"],
        "world-feature-census": ["world"],
        "prefab-data": ["world", "item-data"],
    }
    by_id = {node["id"]: node for node in nodes}

    def depends_on(start: str, target: str, seen=None) -> bool:
        seen = set() if seen is None else seen
        if start == target:
            return True
        if start in seen or start not in by_id:
            return False
        seen.add(start)
        return any(
            depends_on(dep, target, seen)
            for dep in by_id[start]["depends_on"]
        )

    for node in nodes:
        if node["kind"] != "intermediate":
            continue
        for key in optional_context_sections.get(node["intermediate"], []):
            if key not in selected_sections:
                continue
            dependency = f"section:{key}"
            if dependency in node["depends_on"]:
                continue
            if depends_on(dependency, node["id"]):
                continue
            node["depends_on"].append(dependency)


def _node_failure_key(node: dict) -> str | None:
    if node["kind"] == "section":
        return node["section"]
    if node["kind"] == "artifact":
        return artifact_failure_key(node["artifact"])
    return None


def _is_cancelled(error: BaseException, context: ImportContext) -> bool:
    if isinstance(error, ImportCancelled):
        return True
    # import_game.ImportCancelled is a distinct class (the
    # extractor library must not import the orchestrator context).
    if type(error).__name__ == "ImportCancelled":
        return True
    return bool(context.cancel_file and context.cancel_file.exists())



def _external_dependency_error(context: ImportContext, registry: Registry, dependency: str) -> str | None:
    """Verify an already-imported prerequisite is current generation.

    Exact-artifacts plans (mapping/Mesh Depth alone) and section
    requirements outside the plan must never join fresh work against
    a previous game/Atlas generation and stamp it current.
    """
    if dependency.startswith("section:"):
        key = dependency.removeprefix("section:")
        manifest = dataset.section_manifest(context.output, key)
        if manifest is None:
            return f"Required data is not imported: {registry.sections[key]['label']}; import it first"
        expected_code = registry.code_fingerprint(registry.sections[key]["script"])
        if manifest.get("code_fingerprint") != expected_code:
            return f"Required data is out of date: {registry.sections[key]['label']}; reimport it first"
        if context.source_fingerprint and manifest.get("source_fingerprint") != context.source_fingerprint:
            return f"Required data is from a previous game version: {registry.sections[key]['label']}; reimport it first"
        return None
    if dependency.startswith("artifact:"):
        parts = dependency.split(":")
        kind, identity = parts[1], parts[2] if len(parts) > 2 else "palette"
        base = context.output / "map-artifacts"
        folder = {
            "palette": base / "palette",
            "grids": base / "grids" / identity,
            "mesh": base / "meshes" / identity,
            "mapping": base / "mappings" / identity,
        }.get(kind)
        label = {"palette": "Texture Palette", "grids": "Terrain Grid", "mesh": "Terrain Mesh", "mapping": "Texture Mapping"}.get(kind, "Map Data")
        if folder is None or not folder.is_dir():
            return f"{label} {identity} is not imported; import it first"
        try:
            doc = json.loads((folder / "artifact.json").read_text(encoding="utf-8-sig"))
        except (OSError, ValueError):
            return f"{label} {identity} has no valid manifest; reimport it first"
        if doc.get("game_id") != context.game_id:
            return f"{label} {identity} is for another game; reimport it first"
        if context.source_fingerprint and doc.get("source_fingerprint") != context.source_fingerprint:
            return f"{label} {identity} is from a previous game version; reimport it first"
        script_id = {"palette": "extract_palette", "grids": "build_grid", "mesh": "build_mesh", "mapping": "sample_mapping"}.get(kind)
        expected_code = registry.code_fingerprint(script_id) if script_id in registry.scripts else None
        if not expected_code or doc.get("code_fingerprint") != expected_code:
            return f"{label} {identity} is out of date; reimport it first"
        return None
    return f"Unknown import dependency: {dependency}"


def run_import(plan: dict, registry: Registry) -> dict:
    game_id = plan["game_id"]
    verbose = bool(plan.get("verbose"))
    output = fs_ops.normalize_windows_path(Path(plan["output"]).expanduser().resolve())
    expanded = registry.expand_selection(
        plan, game_id, exact_artifacts=bool(plan.get("exact_artifacts"))
    )
    intermediates = expanded.get("intermediates") or []
    if not expanded["sections"] and not expanded["artifacts"] and not intermediates:
        raise ValueError(
            "Select at least one map artifact, data section or "
            "intermediate to import."
        )
    nodes = registry.script_plan(
        expanded, (plan.get("mesh_depth") or {}).get("resolution")
    )
    _add_optional_context_dependencies(nodes, set(expanded["sections"]))
    progress = Progress(nodes, elapsed_offset=plan.get("job_elapsed_seconds") or 0)
    job_plan = {
        "sections": expanded["sections"],
        "artifacts": expanded["artifacts"],
        "scripts": [node["id"] for node in nodes],
        "estimate": registry.estimate(
            expanded,
            mesh_depth_resolution=(plan.get("mesh_depth") or {}).get("resolution"),
        ),
    }
    if intermediates:
        job_plan["intermediates"] = intermediates
    if verbose:
        # Full node dicts (dependencies, resource, fingerprints,
        # estimates) plus every path the job will touch.
        job_plan.update(
            verbose=True,
            game_id=game_id,
            game=plan.get("game"),
            output=str(output),
            scratch=plan.get("scratch"),
            failure_file=str(_failure_file(plan, output)),
            script_status_file=str(_script_status_file(plan, output)),
            source_fingerprint=plan.get("source_fingerprint"),
            nodes=[dict(node) for node in nodes],
            message=(
                f"Verbose import plan: {len(expanded['sections'])} sections, "
                f"{len(expanded['artifacts'])} map artifacts, "
                f"{len(intermediates)} intermediates, {len(nodes)} script nodes."
            ),
        )
    emit("job-plan", **job_plan)
    progress.emit_progress()

    # Old data is untouched until a v2 import succeeds: for a legacy
    # dataset, build into a sibling staging dataset and swap only
    # after every selected script has published. Results staged into
    # that dataset are "staged", not "published": no Imported
    # semantics and no failure clearing until the swap (and composed
    # view) actually lands. A missing/fresh dataset has no old data
    # to protect, so successful sections publish individually and a
    # sibling failure does not discard the whole import.
    gate = dataset.gate(output, game_id)
    if gate in ("repair", "future"):
        raise ValueError(
            "This Imported Data Folder cannot be used. "
            "Choose another folder or update Atlas."
        )
    # An intermediates-only job publishes no section/artifact data:
    # it must neither stage-swap a legacy dataset nor recompose the
    # flat view over one.  Its output is the retained build/cache
    # evidence plus the script-status record.
    publishes_data = any(
        node["kind"] in ("section", "artifact") for node in nodes
    )
    staging_dataset = None
    work_output = output
    if gate == "legacy" and publishes_data:
        staging_dataset = output.with_name(output.name + f".v2-{uuid.uuid4().hex}")
        staging_dataset.mkdir(parents=True)
        work_output = staging_dataset
    elif gate == "missing":
        output.mkdir(parents=True, exist_ok=True)
    work_plan = dict(plan, output=str(work_output), _expanded_sections=expanded["sections"])
    context = ImportContext(work_plan)
    semaphores = {
        name: threading.Semaphore(cap) for name, cap in RESOURCE_CAPS.items()
    }
    by_id = {node["id"]: node for node in nodes}
    results: dict[str, str] = {}
    errors: dict[str, str] = {}
    # Structured terminal result per node, emitted as
    # section-result events and returned in the job result. Rust
    # consumes these, never Imported/Failed log prose. A staged
    # result is superseded by a published/discarded result at
    # finalisation; only published clears a failure record.
    terminal: dict[str, dict] = {}
    root_causes: dict[str, set[str]] = {}
    terminal_lock = threading.Lock()
    # Per-node runtime evidence for script status / verbose events:
    # start/completion timing and measured staging/output sizes.
    runtime: dict[str, dict] = {}
    runtime_lock = threading.Lock()

    def node_runtime(node) -> dict:
        with runtime_lock:
            return runtime.setdefault(node["id"], {})

    def staging_candidate(node) -> Path:
        safe = node["id"].replace(":", "-").replace("/", "-")
        scratch = plan.get("scratch")
        base = Path(scratch).expanduser() if scratch else output.parent
        return base / "v2-staging" / safe

    def verbose_paths(node, entry=None) -> dict:
        entry = entry or {}
        return {
            "game": plan.get("game"),
            "output": str(output),
            "work_output": str(work_output),
            "scratch": plan.get("scratch"),
            "staging_candidate": str(staging_candidate(node)),
            "staging_path": entry.get("staging_path"),
            "output_path": entry.get("output_path"),
            "failure_file": str(_failure_file(plan, output)),
            "script_status_file": str(_script_status_file(plan, output)),
        }

    def emit_node_event(event, node, entry=None, **values) -> None:
        if not verbose:
            return
        entry = entry or node_runtime(node)
        emit(
            event,
            node=node["id"],
            script=node.get("script"),
            kind=node["kind"],
            label=node.get("label"),
            section=node.get("section"),
            intermediate=node.get("intermediate"),
            artifact=node.get("artifact"),
            resource=node.get("resource"),
            depends_on=list(node.get("depends_on") or []),
            external_depends_on=list(node.get("external_depends_on") or []),
            depends_on_scripts=_node_dependency_scripts(
                registry, node.get("depends_on")
            ),
            external_depends_on_scripts=_node_dependency_scripts(
                registry, node.get("external_depends_on")
            ),
            code_fingerprint=node.get("code_fingerprint")
            or (
                registry.code_fingerprint(node["script"])
                if node.get("script") in registry.scripts
                else None
            ),
            source_fingerprint=context.source_fingerprint
            or plan.get("source_fingerprint"),
            game_id=game_id,
            estimate=node.get("estimate"),
            node_dict=dict(node),
            paths=verbose_paths(node, entry),
            started_unix=entry.get("started_unix"),
            completed_unix=entry.get("completed_unix"),
            duration_seconds=entry.get("duration_seconds"),
            bytes=entry.get("bytes"),
            files=entry.get("files"),
            staging_bytes=entry.get("staging_bytes"),
            staging_files=entry.get("staging_files"),
            output_bytes=entry.get("output_bytes"),
            output_files=entry.get("output_files"),
            **values,
        )

    def status_record(node, status, message, detail=None) -> dict:
        """Script-status record for one terminal node result."""
        entry = node_runtime(node)
        now = time.time()
        # Completion is when the script itself finished; a staged
        # result later superseded by published/discarded keeps the
        # original timing and sizes.
        entry.setdefault("completed_unix", now)
        if entry.get("duration_seconds") is None:
            started = entry.get("started_monotonic")
            entry["duration_seconds"] = (
                max(0.0, time.monotonic() - started)
                if started is not None
                else 0.0
            )
        state, stale_reason = {
            "published": ("imported", None),
            "staged": (
                "stale",
                "Staged for publication; not yet published",
            ),
            "discarded": (
                "stale",
                "Staged import was discarded; existing data retained",
            ),
            "failed": ("failed", None),
            "dependency-failed": ("dependency-failed", None),
            "cancelled": ("cancelled", None),
            "unschedulable": ("failed", None),
        }.get(status, ("failed", None))
        notes = []
        if entry.get("started_unix") is None:
            notes.append("the script never ran")
        if entry.get("measure_note"):
            notes.append(entry["measure_note"])
        if status == "unschedulable":
            notes.append("the node was unschedulable in the import plan")
        record_detail = detail
        if notes:
            note_text = "; ".join(notes)
            record_detail = (
                f"{record_detail}\n[{note_text}]" if record_detail else note_text
            )
        script_id = node.get("script") or node["id"]
        return {
            "script": script_id,
            "state": state,
            "node": node["id"],
            "kind": node["kind"],
            "section": node.get("section"),
            "intermediate": node.get("intermediate"),
            "artifact": node.get("artifact"),
            "label": node.get("label"),
            "resource": node.get("resource"),
            "estimate": node.get("estimate"),
            "bytes": entry.get("bytes"),
            "files": entry.get("files") or 0,
            "started_unix": entry.get("started_unix"),
            "completed_unix": entry.get("completed_unix"),
            "duration_seconds": entry.get("duration_seconds"),
            "updated_unix": now,
            "code_fingerprint": node.get("code_fingerprint")
            or (
                registry.code_fingerprint(script_id)
                if script_id in registry.scripts
                else None
            ),
            "depends_on": list(node.get("depends_on") or []),
            "external_depends_on": list(node.get("external_depends_on") or []),
            "depends_on_scripts": _node_dependency_scripts(
                registry, node.get("depends_on")
            ),
            "external_depends_on_scripts": _node_dependency_scripts(
                registry, node.get("external_depends_on")
            ),
            "message": message,
            "detail": _bounded_status_detail(record_detail),
            "game_id": game_id,
            "source_fingerprint": context.source_fingerprint
            or plan.get("source_fingerprint"),
            "stale_reason": stale_reason,
            "staging_path": entry.get("staging_path"),
            "output_path": entry.get("output_path"),
            "staging_bytes": entry.get("staging_bytes"),
            "staging_files": entry.get("staging_files") or 0,
            "output_bytes": entry.get("output_bytes"),
            "output_files": entry.get("output_files") or 0,
        }

    def record_terminal(node, status, message, detail=None, *, emit_event=True):
        key = _node_failure_key(node)
        result = {
            "node": node["id"],
            "kind": node["kind"],
            "key": key,
            "status": status,
            "published": status == "published",
            "message": message,
        }
        if detail:
            result["detail"] = detail
        with terminal_lock:
            terminal[node["id"]] = result
        # Every node of every import records script status, whether
        # or not the plan is verbose; verbose also emits the event.
        _record_script_status(
            plan,
            output,
            [status_record(node, status, message, detail)],
            emit_events=verbose,
        )
        if emit_event:
            emit("section-result", **result)
        return result

    def finish_node_event(node, status, message, detail=None) -> None:
        entry = node_runtime(node)
        emit_node_event(
            "node-finish",
            node,
            entry,
            status=status,
            state=status_record(node, status, message, detail)["state"]
            if verbose
            else None,
            message=f"Node finished: {node['id']} {status}: {message}",
            detail=_bounded_status_detail(detail),
        )


    def fail_node(node, status, message, detail=None, causes=None):
        """Dependency-failed / unschedulable / failed terminal:
        a failure record for section/artifact nodes, structured
        result for every node."""
        message = concise_failure_message(message, node["label"])
        results[node["id"]] = "failed"
        errors[node["id"]] = message
        root_causes[node["id"]] = set(causes or {message})
        key = _node_failure_key(node)
        if key:
            _record_failure(plan, output, key, message)
        record_terminal(node, status, message, detail)
        if key:
            emit(
                "section-failed",
                key=key,
                message=f"Failed Import: {node['label']}: {message}",
                detail=detail or message,
            )
        progress.update(node["id"], "failed")
        finish_node_event(node, status, message, detail)

    def cancel_node(node, message="Import cancelled"):
        results[node["id"]] = "cancelled"
        errors[node["id"]] = message
        record_terminal(node, "cancelled", message)
        progress.update(node["id"], "failed")
        finish_node_event(node, "cancelled", message)

    def execute(node: dict) -> None:
        node_id = node["id"]
        cancelled_dependencies = [
            dep for dep in node["depends_on"] if results.get(dep) == "cancelled"
        ]
        if cancelled_dependencies or (
            context.cancel_file and context.cancel_file.exists()
        ):
            cancel_node(node)
            return
        failed_dependencies = [
            dep for dep in node["depends_on"] if results.get(dep) == "failed"
        ]
        if failed_dependencies:
            fail_node(
                node,
                "dependency-failed",
                "Required data failed: "
                + ", ".join(by_id[dep]["label"] for dep in failed_dependencies),
                causes=set().union(
                    *(root_causes.get(dep, {errors.get(dep, "failed")}) for dep in failed_dependencies)
                ),
            )
            return
        external_errors = [
            error
            for dependency in node.get("external_depends_on", [])
            if (error := _external_dependency_error(context, registry, dependency))
        ]
        if external_errors:
            fail_node(node, "dependency-failed", "; ".join(external_errors))
            return
        semaphore = semaphores.get(node["resource"], semaphores["cpu"])
        with semaphore:
            entry = node_runtime(node)
            entry["started_unix"] = time.time()
            entry["started_monotonic"] = time.monotonic()
            progress.update(node_id, "running", reset=True)
            context.set_progress_sink(node_id, progress.report)
            emit_node_event(
                "node-start",
                node,
                entry,
                status="running",
                state="running",
                message=f"Node started: {node_id} ({node.get('script')})",
            )
            try:
                context.check_cancel()
                module = _script_module(node["script"])
                staging = module.run(context, node)
                # Measure staging before publishing moves it; the
                # published output is measured again below and wins
                # for bytes/files when it exists.
                entry["staging_path"] = str(staging)
                measured, count, note = _measure_path(Path(staging))
                entry["staging_bytes"] = measured
                entry["staging_files"] = count
                entry["bytes"] = measured
                entry["files"] = count
                if note:
                    entry["measure_note"] = note
                context.check_cancel()
                if node["kind"] in ("section", "artifact"):
                    if node["kind"] == "section":
                        section = registry.sections[node["section"]]
                        context.copy_to_build_data(Path(staging), section["files"])
                        context.importer.verify_source_unchanged()
                        with context.locks["publish"]:
                            dataset.ensure_root_manifest(
                                work_output, game_id, context.source_fingerprint,
                                plan.get("game"), update_source=False,
                            )
                            dataset.publish_section(
                                work_output, section, Path(staging), game_id=game_id,
                                source_fingerprint=context.source_fingerprint,
                                script_id=node["script"], fingerprint=_fingerprint(context, node),
                                code_fingerprint=node.get("code_fingerprint"),
                                runtime_fingerprint=_runtime_fingerprint(context),
                            )
                    else:
                        context.importer.verify_source_unchanged()
                        with context.locks["publish"]:
                            dataset.ensure_root_manifest(
                                work_output, game_id, context.source_fingerprint,
                                plan.get("game"), update_source=False,
                            )
                            _publish_artifact(context, node, Path(staging))
                    destination = (
                        dataset.section_dir(work_output, node["section"])
                        if node["kind"] == "section"
                        else _artifact_destination(work_output, node["artifact"])
                    )
                    entry["output_path"] = str(destination)
                    measured, count, note = _measure_path(destination)
                    entry["output_bytes"] = measured
                    entry["output_files"] = count
                    if measured is not None:
                        entry["bytes"] = measured
                        entry["files"] = count
                        entry.pop("measure_note", None)
                    elif note:
                        entry["measure_note"] = note
                    key = _node_failure_key(node)
                    if staging_dataset is not None:
                        record_terminal(
                            node, "staged", f"Staged {node['label']} for publication"
                        )
                    else:
                        record_terminal(node, "published", f"Imported {node['label']}")
                        emit(
                            "section-complete",
                            key=key,
                            message=f"Imported {node['label']}",
                        )
                elif node["kind"] in ("artifact-part", "intermediate"):
                    entry["output_path"] = entry.get("staging_path")
                    entry["output_bytes"] = entry.get("staging_bytes")
                    entry["output_files"] = entry.get("staging_files")
                    record_terminal(
                        node, "published", f"Completed {node['label']}"
                    )
                results[node_id] = "done"
                progress.update(node_id, "done", 1.0)
                emit(
                    "node-timing",
                    node=node_id,
                    seconds=progress.node_elapsed(node_id),
                    message=(
                        f"{node['label']} timing: "
                        f"{progress.node_elapsed(node_id) or 0:.1f}s"
                    ),
                )
                terminal_status = terminal.get(node_id, {}).get(
                    "status", "published"
                )
                finish_node_event(
                    node,
                    terminal_status,
                    terminal.get(node_id, {}).get(
                        "message", f"Completed {node['label']}"
                    ),
                )
            except BaseException as error:  # noqa: BLE001 - reported per node
                if entry.get("bytes") is None and node["kind"] in (
                    "section", "artifact", "artifact-part"
                ):
                    candidate = staging_candidate(node)
                    if candidate.exists():
                        measured, count, note = _measure_path(candidate)
                        entry["staging_path"] = str(candidate)
                        entry["staging_bytes"] = measured
                        entry["staging_files"] = count
                        entry["bytes"] = measured
                        entry["files"] = count
                        entry["measure_note"] = (
                            "partial staging measured after failure"
                            + (f"; {note}" if note else "")
                        )
                    else:
                        entry["measure_note"] = (
                            "no staging/output was available to measure "
                            "after failure"
                        )
                elif entry.get("bytes") is None:
                    entry["measure_note"] = (
                        "no staging/output was available to measure "
                        "after failure"
                    )
                if _is_cancelled(error, context):
                    cancel_node(node, str(error) or "Import cancelled")
                    return
                detail = "".join(
                    traceback.format_exception(type(error), error, error.__traceback__)
                ).strip()
                message = str(error) or type(error).__name__
                print(f"Failed Import: {node['label']}: {message}", flush=True)
                print(detail, flush=True)
                fail_node(node, "failed", message, detail)
                emit(
                    "node-timing",
                    node=node_id,
                    seconds=progress.node_elapsed(node_id),
                    message=(
                        f"{node['label']} timing: "
                        f"{progress.node_elapsed(node_id) or 0:.1f}s"
                    ),
                )
            finally:
                context.clear_progress_sink()

    try:
        # DAG scheduling: a node runs when its dependencies finish.
        # Independent branches continue after a sibling failure.
        pending = {node["id"] for node in nodes}
        with concurrent.futures.ThreadPoolExecutor(
            max_workers=max(2, min(8, len(nodes) or 1))
        ) as pool:
            futures: dict[concurrent.futures.Future, str] = {}
            while pending or futures:
                ready = [
                    by_id[node_id]
                    for node_id in pending
                    if all(dep in results for dep in by_id[node_id]["depends_on"])
                ]
                for node in ready:
                    pending.discard(node["id"])
                    progress.update(node["id"], "queued")
                    futures[pool.submit(execute, node)] = node["id"]
                if not futures:
                    for node_id in sorted(pending):
                        node = by_id[node_id]
                        blockers = [
                            dep
                            for dep in node["depends_on"]
                            if dep not in results
                        ]
                        fail_node(
                            node,
                            "unschedulable",
                            "Unschedulable import plan: waiting on "
                            + ", ".join(blockers or ["unknown dependency"]),
                        )
                    break
                done, _ = concurrent.futures.wait(
                    futures, return_when=concurrent.futures.FIRST_COMPLETED
                )
                for future in done:
                    futures.pop(future)
                    future.result()
        failed_sections = [
            node["section"]
            for node in nodes
            if node["kind"] == "section" and results.get(node["id"]) == "failed"
        ]
        failed_artifacts = [
            node["artifact"]
            for node in nodes
            if node["kind"] == "artifact" and results.get(node["id"]) == "failed"
        ]
        cancelled = any(value == "cancelled" for value in results.values())
        failed_nodes = [
            node["id"] for node in nodes if results.get(node["id"]) == "failed"
        ]
        failed_intermediates = []
        for node in nodes:
            if (
                node["kind"] == "intermediate"
                and results.get(node["id"]) == "failed"
                and node.get("intermediate") not in failed_intermediates
            ):
                failed_intermediates.append(node.get("intermediate"))
        published_keys: list[str] = []
        if staging_dataset is not None:
            if failed_nodes or cancelled:
                shutil.rmtree(staging_dataset, ignore_errors=True)
                # Staged work was discarded with the staging
                # dataset: it neither clears nor creates a failure
                # record, and its terminal result says so.
                for node in nodes:
                    if terminal.get(node["id"], {}).get("status") == "staged":
                        record_terminal(
                            node,
                            "discarded",
                            "Staged import was discarded; existing data retained",
                        )
            else:
                with context.locks["publish"]:
                    dataset.compose_view(staging_dataset, registry)
                backup = output.with_name(output.name + f".old-{uuid.uuid4().hex}")
                had_previous = output.exists()
                if had_previous:
                    dataset.replace_with_retry(output, backup)
                try:
                    dataset.replace_with_retry(staging_dataset, output)
                except BaseException:
                    if had_previous and backup.exists() and not output.exists():
                        dataset.replace_with_retry(backup, output)
                    raise
                if backup.exists():
                    shutil.rmtree(backup, ignore_errors=True)
                # The swap landed: staged results are published
                # only now, and only now may failures clear.
                for node in nodes:
                    if terminal.get(node["id"], {}).get("status") == "staged":
                        key = _node_failure_key(node)
                        record_terminal(node, "published", f"Imported {node['label']}")
                        emit(
                            "section-complete",
                            key=key,
                            message=f"Imported {node['label']}",
                        )
                        if key:
                            published_keys.append(key)
        elif publishes_data:
            with context.locks["publish"]:
                dataset.compose_view(output, registry)
            published_keys = [
                result["key"]
                for result in terminal.values()
                if result["status"] == "published" and result["key"]
            ]
        else:
            published_keys = []
        # Root source flips once, at job finalisation, only when
        # something actually published: a job that fails or cancels
        # midway must not suddenly mark every untouched section Out
        # of Date before its own results land. Per-section manifests
        # carry their own source fingerprint regardless.
        if published_keys and context.source_fingerprint:
            with context.locks["publish"]:
                dataset.ensure_root_manifest(
                    output, game_id, context.source_fingerprint, plan.get("game")
                )
        # Clearing happens once, after the staging swap / publish
        # and composed view, never per staged section.
        for key in published_keys:
            _record_failure(plan, output, key, None)
        context.succeeded = not failed_nodes and not cancelled
        failed_item_nodes = [
            node
            for node in nodes
            if node["kind"] in ("section", "artifact")
            and results.get(node["id"]) == "failed"
        ]
        if not failed_item_nodes:
            # Intermediates-only (or artifact-part) failure must
            # still surface in the summary, not vanish because no
            # section/artifact was selected.
            failed_item_nodes = [
                node for node in nodes if results.get(node["id"]) == "failed"
            ]
        failed_items = [
            {"label": node["label"], "kind": node["kind"]}
            for node in failed_item_nodes
        ]
        cause_counts = {}
        for node in failed_item_nodes:
            for cause in root_causes.get(node["id"], set()):
                cause_counts[cause] = cause_counts.get(cause, 0) + 1
        failure_summary = {
            "title": "Import Failed",
            "failed_items": failed_items,
            "root_causes": [
                {"message": cause, "affected_count": count}
                for cause, count in sorted(cause_counts.items())
            ],
        }
        job_result = {
            "sections": expanded["sections"],
            "artifacts": expanded["artifacts"],
            "failed_sections": failed_sections,
            "failed_artifacts": failed_artifacts,
            "cancelled": cancelled,
            "errors": errors,
            "failure_summary": failure_summary,
            "results": [terminal[node["id"]] for node in nodes if node["id"] in terminal],
        }
        if intermediates or verbose:
            job_result["intermediates"] = intermediates
        if failed_intermediates or verbose:
            job_result["failed_intermediates"] = failed_intermediates
        if (failed_nodes and not failed_sections and not failed_artifacts) or verbose:
            job_result["failed_nodes"] = failed_nodes
        if verbose:
            job_result["verbose"] = True
            job_result["script_status_file"] = str(
                _script_status_file(plan, output)
            )
            job_result["nodes"] = [dict(node) for node in nodes]
        emit("job-result", message="Import results recorded", **job_result)
        return job_result
    finally:
        context.close()


def _mark_scripts_deleted(
    plan: dict,
    output: Path,
    registry: Registry,
    targets: list[tuple[str, str]],
) -> dict:
    """Mark target scripts not-imported and every transitive
    dependent stale in the script-status file.

    ``targets`` is (script_id, reason) pairs.  Previous records are
    preserved (bytes/files/timing/fingerprints/paths) with only
    state/message/detail/stale_reason/updated_unix changed, so the
    evidence of what last ran survives the marking.  Section or
    artifact data removal is the caller's business: for
    delete_scripts/intermediates plans Rust handles it, and this
    function deletes nothing on disk beyond the status merge.
    Emits a script-status event per affected script plus one
    script-delete summary, verbose or not.
    """
    game_id = plan["game_id"]
    reasons: dict[str, list[str]] = {}
    for script_id, reason in targets:
        reasons.setdefault(script_id, [])
        if reason not in reasons[script_id]:
            reasons[script_id].append(reason)
    target_ids = list(reasons)
    stale_ids = _transitive_dependents(registry, target_ids)
    previous = _read_script_status(plan, output)
    now = time.time()
    records: list[dict] = []

    def marked(script_id, state, message, detail, stale_reason):
        prior = previous.get(script_id)
        if prior:
            record = {
                key: value
                for key, value in prior.items()
                if key != "nodes"
            }
            record.update(
                script=script_id,
                state=state,
                message=message,
                detail=_bounded_status_detail(detail),
                stale_reason=stale_reason,
                game_id=game_id,
                updated_unix=now,
                previous_state=prior.get("state"),
                _update_all_nodes=True,
            )
            # Fill any contract field an older/partial record lacks.
            for field in (
                "node", "kind", "section", "intermediate", "bytes",
                "files", "started_unix", "completed_unix",
                "duration_seconds", "code_fingerprint", "depends_on",
                "external_depends_on", "source_fingerprint",
            ):
                record.setdefault(field, None)
            if record.get("files") is None:
                record["files"] = 0
            if record.get("depends_on") is None:
                record["depends_on"] = []
            if record.get("external_depends_on") is None:
                record["external_depends_on"] = []
            return record
        return {
            **_synthesized_status_record(
                registry,
                script_id,
                state,
                game_id=game_id,
                message=message,
                detail=detail,
                stale_reason=stale_reason,
                source_fingerprint=plan.get("source_fingerprint"),
            ),
            "_update_all_nodes": True,
        }

    for script_id in target_ids:
        reason_text = "; ".join(reasons[script_id])
        records.append(
            marked(
                script_id,
                "not-imported",
                f"Not imported: {script_id} deleted ({reason_text})",
                (
                    f"Marked not-imported by delete plan: {reason_text}. "
                    "Previous bytes/files/timing are preserved where a "
                    "record existed."
                ),
                None,
            )
        )
    target_text = ", ".join(target_ids)
    for script_id in stale_ids:
        stale_reason = (
            f"Depends (directly or transitively) on deleted "
            f"script(s): {target_text}"
        )
        records.append(
            marked(
                script_id,
                "stale",
                f"Stale: {script_id} depends on deleted {target_text}",
                stale_reason
                + ". Previous bytes/files/timing are preserved where a "
                "record existed; reimport to refresh.",
                stale_reason,
            )
        )
    path = _record_script_status(plan, output, records, emit_events=True)
    emit(
        "script-delete",
        delete_scripts=target_ids,
        not_imported_scripts=target_ids,
        stale_scripts=stale_ids,
        script_status_file=str(path or _script_status_file(plan, output)),
        game_id=game_id,
        verbose=bool(plan.get("verbose")),
        message=(
            f"Script delete: {len(target_ids)} script(s) marked "
            f"not-imported ({target_text or 'none'}), "
            f"{len(stale_ids)} dependent script(s) marked stale"
            + (f" ({', '.join(stale_ids)})" if stale_ids else "")
            + "."
        ),
    )
    return {
        "not_imported_scripts": target_ids,
        "stale_scripts": stale_ids,
        "script_status_file": str(path or _script_status_file(plan, output)),
    }


def run_delete(plan: dict, registry: Registry) -> dict:
    game_id = plan["game_id"]
    output = fs_ops.normalize_windows_path(Path(plan["output"]).expanduser().resolve())
    expanded = registry.expand_selection(plan, game_id, include_requires=False)
    intermediates = expanded.get("intermediates") or []
    delete_scripts = plan.get("delete_scripts") or []
    if not isinstance(delete_scripts, list) or any(
        not isinstance(script_id, str) or script_id not in registry.scripts
        for script_id in delete_scripts
    ):
        unknown = [
            script_id
            for script_id in delete_scripts
            if not isinstance(script_id, str)
            or script_id not in registry.scripts
        ] if isinstance(delete_scripts, list) else delete_scripts
        raise ValueError(f"Unknown import script: {unknown!r}.")
    delete_scripts = list(dict.fromkeys(delete_scripts))
    delete_views = bool(plan.get("delete_composed_views"))
    if (
        not expanded["sections"]
        and not expanded["artifacts"]
        and not intermediates
        and not delete_scripts
        and not delete_views
    ):
        raise ValueError(
            "Select at least one map artifact, data section, "
            "intermediate or script to delete."
        )
    gate = dataset.gate(output, game_id)
    if gate in ("repair", "future"):
        raise ValueError(
            "This Imported Data Folder cannot be used, so delete is unavailable."
        )
    deleted_sections: list[str] = []
    if gate == "ready":
        dataset.delete_sections(output, expanded["sections"], registry)
        deleted_sections = list(expanded["sections"])
        for key in expanded["sections"]:
            _record_failure(plan, output, key, None)
    elif expanded["sections"]:
        message = (
            f"WARNING: section data was not deleted because the "
            f"dataset gate is {gate!r}; script status was not marked "
            f"for section(s): {', '.join(expanded['sections'])}."
        )
        print(message, flush=True)
        emit("warning", message=message)
    # Delete exactly the confirmed set. Dependent mapping/Mesh
    # Depth artifacts are kept (and become unavailable) unless
    # they were named in the plan themselves; nothing expands
    # silently here.
    for entry in expanded["artifacts"]:
        folder = _artifact_destination(output, entry)
        if folder.exists():
            trash = folder.with_name(folder.name + f".delete-{uuid.uuid4().hex}")
            dataset.replace_with_retry(folder, trash)
            shutil.rmtree(trash, ignore_errors=True)
        _record_failure(plan, output, artifact_failure_key(entry), None)
    if delete_views:
        # All/Map delete only: composed views hardlink artifact
        # files, so leaving them would keep the disk space the
        # delete was meant to free. Named explicitly in the plan,
        # never inferred from the artifact set.
        views = output / "map-artifacts" / "views"
        if views.exists():
            trash = views.with_name(views.name + f".delete-{uuid.uuid4().hex}")
            dataset.replace_with_retry(views, trash)
            shutil.rmtree(trash, ignore_errors=True)
    if gate == "ready" and (expanded["sections"] or expanded["artifacts"]):
        dataset.compose_view(output, registry)
    # Script-status marking.  delete_scripts/intermediates targets
    # delete no section data here (Rust handles that); a section or
    # artifact actually deleted above marks its own script
    # not-imported.  Every transitive dependent goes stale.
    targets: list[tuple[str, str]] = []
    for script_id in delete_scripts:
        targets.append((script_id, "named in delete_scripts"))
    for intermediate_id in intermediates:
        targets.append(
            (
                registry.intermediates[intermediate_id]["script"],
                f"intermediate {intermediate_id} named for delete",
            )
        )
    for key in deleted_sections:
        targets.append(
            (registry.sections[key]["script"], f"section {key} deleted")
        )
    for entry in expanded["artifacts"]:
        targets.append(
            (
                _ARTIFACT_SCRIPTS[entry["kind"]],
                f"artifact {entry['kind']}:{entry['id']} deleted",
            )
        )
    marking = (
        _mark_scripts_deleted(plan, output, registry, targets)
        if targets
        else {"not_imported_scripts": [], "stale_scripts": []}
    )
    emit("complete", stage="Deleted", message="Deleted")
    return {
        **expanded,
        "delete_scripts": delete_scripts,
        **marking,
    }


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plan", help="JSON plan, inline or a path to a JSON file")
    parser.add_argument("--plan-file", type=Path)
    args = parser.parse_args(argv)
    if args.plan_file:
        plan = json.loads(args.plan_file.read_text(encoding="utf-8"))
    elif args.plan and Path(args.plan).is_file():
        plan = json.loads(Path(args.plan).read_text(encoding="utf-8"))
    elif args.plan:
        plan = json.loads(args.plan)
    else:
        parser.error("--plan or --plan-file is required")
    registry = Registry()
    action = plan.get("action", "import")
    try:
        if action in ("import", "reimport"):
            result = run_import(plan, registry)
            any_failed = bool(
                result["failed_sections"]
                or result["failed_artifacts"]
                or result.get("failed_intermediates")
                or result.get("failed_nodes")
            )
            if result.get("cancelled") and not any_failed:
                emit(
                    "error",
                    stage="Import cancelled",
                    message="Import cancelled. Existing data was retained.",
                    detail=json.dumps(result["errors"], indent=2),
                )
                return 2
            if any_failed:
                import map_artifacts

                def artifact_name(entry):
                    if entry["kind"] == "palette":
                        return "Texture Palette"
                    option = map_artifacts.BY_ID.get(entry["id"])
                    kind = {
                        "grids": "Grid",
                        "mesh": "Mesh",
                        "mapping": "Mapping",
                        "mesh-depth": "Mesh Depth",
                    }.get(entry["kind"], "Map Data")
                    if option is None:
                        return kind
                    source, _, detail = map_artifacts.label(option).partition(
                        " – "
                    )
                    if entry["kind"] == "mesh-depth":
                        return f"Mesh Depth – {source} – {detail}"
                    return f"{source} {kind} – {detail}"

                emit(
                    "error",
                    stage="Import failed",
                    message="Import Failed",
                    failure_summary=result["failure_summary"],
                    detail=json.dumps(result["errors"], indent=2),
                )
                return 1
            emit("complete", stage="Import complete", message="Import complete")
            return 0
        if action == "delete":
            run_delete(plan, registry)
            return 0
        if action == "status":
            output = fs_ops.normalize_windows_path(Path(plan["output"]).expanduser().resolve())
            print(
                json.dumps(
                    {
                        "gate": dataset.gate(output, plan["game_id"]),
                        "sections": dataset.all_statuses(
                            output,
                            registry,
                            plan["game_id"],
                            failures=_read_failures(_failure_file(plan, output)),
                            source_fingerprint=plan.get("source_fingerprint"),
                        ),
                    },
                    indent=2,
                )
            )
            return 0
        parser.error(f"Unknown action: {action}")
    except Exception as error:  # noqa: BLE001 - UI needs a short message
        import traceback

        emit(
            "error",
            stage="Import failed",
            message=concise_failure_message(error),
            detail=traceback.format_exc(),
        )
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
