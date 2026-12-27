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
     "checkboxes": [...], "basic_preset": "low|standard|ultra",
     "basic_cards": {"crafting": true, ...}}
"""

from __future__ import annotations

import argparse
import concurrent.futures
import hashlib
import importlib
import json
import os
import shutil
import sys
import threading
import traceback
import time
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

from lib import dataset  # noqa: E402
from lib.context import ImportContext  # noqa: E402
from lib.registry import Registry  # noqa: E402

RESOURCE_CAPS = {"cpu": 4, "assetstudio": 2, "terrain": 1, "io": 1}
_started = time.monotonic()


def emit(event: str = "progress", **values) -> None:
    print(json.dumps({"event": event, **values}, default=str), flush=True)


class Progress:
    """Weighted overall progress from the plan's script estimates."""

    def __init__(self, nodes: list[dict]):
        self.nodes = nodes
        self.state = {node["id"]: "pending" for node in nodes}
        # None is honest indeterminate: a running script with no
        # real completed/total count yet contributes nothing to the
        # weighted overall instead of a fixed invented percentage.
        self.fraction = {node["id"]: None for node in nodes}
        self.detail = {node["id"]: None for node in nodes}
        self._reported_at = {}
        self._reported_fraction = {}
        self.lock = threading.Lock()
        self.started = time.monotonic()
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

    def report(self, node_id: str, fraction: float, detail: str | None = None) -> None:
        """Real intra-script progress from a completed/total count.

        A script may run several counted operations in sequence, so
        the reported fraction is monotonic within the node and capped
        below complete until the node itself finishes. Updates are
        throttled so a fast count cannot flood the UI.
        """
        fraction = max(0.0, min(0.99, fraction))
        with self.lock:
            if self.state.get(node_id) != "running":
                return
            previous = self.fraction[node_id] or 0.0
            fraction = max(previous, fraction)
            now = time.monotonic()
            last_at = self._reported_at.get(node_id, 0.0)
            last_fraction = self._reported_fraction.get(node_id, -1.0)
            self.fraction[node_id] = fraction
            if detail:
                self.detail[node_id] = detail
            if fraction - last_fraction < 0.01 and now - last_at < 1.0:
                return
            self._reported_at[node_id] = now
            self._reported_fraction[node_id] = fraction
        self.update(node_id, "running")

    def update(
        self,
        node_id: str,
        state: str,
        fraction: float | None = None,
        *,
        reset: bool = False,
    ) -> None:
        with self.lock:
            self.state[node_id] = state
            if reset:
                self.fraction[node_id] = None
                self.detail[node_id] = None
                self._reported_at.pop(node_id, None)
                self._reported_fraction.pop(node_id, None)
            if fraction is not None:
                self.fraction[node_id] = max(0.0, min(1.0, fraction))
            if state == "done":
                self.fraction[node_id] = 1.0
                self.detail[node_id] = None
            elif state == "failed":
                self.fraction[node_id] = None
                self.detail[node_id] = None
            total = sum(self.weight.values()) or 1.0
            done = sum(
                self.weight[node_id] * (self.fraction[node_id] or 0.0)
                for node_id in self.weight
            )
            overall = done / total
            elapsed = time.monotonic() - self.started
            remaining = (
                elapsed * (1.0 - overall) / overall if overall > 0.01 else None
            )
            current = next(
                (
                    node["label"]
                    for node in self.nodes
                    if self.state[node["id"]] == "running"
                ),
                None,
            )
            emit(
                "script-progress",
                script_progress=overall,
                progress=overall,
                remaining_seconds=remaining,
                current_step=current,
                steps=[
                    {
                        "name": node["label"],
                        "id": node["id"],
                        "state": "active" if self.state[node["id"]] == "running" else self.state[node["id"]],
                        "fraction": self.fraction[node["id"]],
                        "detail": self.detail[node["id"]],
                    }
                    for node in self.nodes
                ],
                footer=current,
            )


def _script_module(script_id: str):
    return importlib.import_module(f"scripts.{script_id}")


def _fingerprint(context: ImportContext, node: dict) -> str:
    digest = hashlib.sha256()
    digest.update(context.source_fingerprint.encode())
    digest.update(node["id"].encode())
    paths = [
        HERE / "scripts" / f"{node['script']}.py",
        HERE / "lib/stages.py",
        HERE / "registry.json",
    ]
    # Declared extractor dependencies (for Builder Catalogue, the
    # Base Planning extractor and the modules it imports) are part
    # of the section fingerprint, so changing floorplan generation
    # cannot leave an old section looking current.
    paths.extend(HERE.parent / name for name in node.get("fingerprint_files", []))
    for path in paths:
        digest.update(str(path.relative_to(HERE.parent)).encode())
        if path.is_file():
            digest.update(path.read_bytes())
        else:
            digest.update(b"<missing>")
    return digest.hexdigest()


def _failure_file(plan: dict, output: Path) -> Path:
    return Path(plan.get("failure_file") or (output.parent / "import-failures.json"))


def _read_failures(path: Path) -> dict:
    try:
        value = json.loads(path.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError):
        return {}
    return value if isinstance(value, dict) else {}


_failure_lock = threading.Lock()


def _record_failure(plan: dict, output: Path, key: str, message: str | None) -> None:
    with _failure_lock:
        _record_failure_locked(plan, output, key, message)


def _record_failure_locked(plan: dict, output: Path, key: str, message: str | None) -> None:
    path = _failure_file(plan, output)
    failures = _read_failures(path)
    if message is None:
        failures.pop(key, None)
    else:
        failures[key] = {"failed_at_unix": int(time.time()), "message": message}
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + f".tmp-{uuid.uuid4().hex}")
    temporary.write_text(json.dumps(failures, indent=2) + "\n", encoding="utf-8")
    dataset.replace_with_retry(temporary, path)


def _publish_artifact(context: ImportContext, node: dict, staging: Path) -> None:
    entry = node["artifact"]
    kind, identity = entry["kind"], entry["id"]
    base = context.output / "map-artifacts"
    if kind == "palette":
        destination = base / "palette"
    elif kind == "grids":
        destination = base / "grids" / identity
    elif kind == "mesh":
        destination = base / "meshes" / identity
    elif kind == "mapping":
        destination = base / "mappings" / identity
    elif kind == "mesh-depth":
        destination = base / "mesh-depth" / f"{identity}--{entry.get('grid_id')}"
    else:
        raise ValueError(f"Unknown artifact kind {kind}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    if staging.resolve() == destination.resolve():
        return
    import map_artifacts

    map_artifacts.describe(
        staging,
        kind,
        identity,
        entry.get("grid_id"),
        fingerprint=context.source_fingerprint,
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


def run_import(plan: dict, registry: Registry) -> dict:
    game_id = plan["game_id"]
    output = Path(plan["output"]).expanduser().resolve()
    expanded = registry.expand_selection(plan, game_id)
    nodes = registry.script_plan(expanded)
    _add_optional_context_dependencies(nodes, set(expanded["sections"]))
    progress = Progress(nodes)
    emit(
        "job-plan",
        sections=expanded["sections"],
        artifacts=expanded["artifacts"],
        scripts=[node["id"] for node in nodes],
        estimate=registry.estimate(expanded),
    )
    progress.update(nodes[0]["id"], "pending", reset=True) if nodes else None

    # Old data is untouched until a v2 import succeeds: when the
    # dataset is not already v2, build into a sibling staging dataset
    # and swap only after every selected script has published.
    gate = dataset.gate(output, game_id)
    if gate in ("repair", "future"):
        raise ValueError(f"Imported data is {gate}; choose another imported-data folder or update Atlas")
    staging_dataset = None
    work_output = output
    if gate != "ready":
        staging_dataset = output.with_name(output.name + f".v2-{uuid.uuid4().hex}")
        staging_dataset.mkdir(parents=True)
        work_output = staging_dataset
    work_plan = dict(plan, output=str(work_output))
    context = ImportContext(work_plan)
    semaphores = {
        name: threading.Semaphore(cap) for name, cap in RESOURCE_CAPS.items()
    }
    by_id = {node["id"]: node for node in nodes}
    results: dict[str, str] = {}
    errors: dict[str, str] = {}

    def execute(node: dict) -> None:
        node_id = node["id"]
        failed_dependencies = [
            dep for dep in node["depends_on"] if results.get(dep) == "failed"
        ]
        if failed_dependencies:
            results[node_id] = "failed"
            errors[node_id] = "Dependency failed: " + "; ".join(
                f"{dep}: {errors.get(dep, 'failed')}"
                for dep in failed_dependencies
            )
            progress.update(node_id, "failed")
            return
        progress.update(node_id, "running", reset=True)
        semaphore = semaphores.get(node["resource"], semaphores["cpu"])
        with semaphore:
            context.set_progress_sink(node_id, progress.report)
            try:
                context.check_cancel()
                module = _script_module(node["script"])
                staging = module.run(context, node)
                context.check_cancel()
                if node["kind"] == "section":
                    section = registry.sections[node["section"]]
                    context.copy_to_build_data(Path(staging), section["files"])
                    with context.locks["publish"]:
                        dataset.ensure_root_manifest(work_output, game_id, context.source_fingerprint, plan.get("game"))
                        dataset.publish_section(
                            work_output, section, Path(staging), game_id=game_id,
                            source_fingerprint=context.source_fingerprint,
                            script_id=node["script"], fingerprint=_fingerprint(context, node),
                        )
                    _record_failure(plan, output, node["section"], None)
                    emit(
                        "section-complete",
                        key=node["section"],
                        message=f"Imported {node['section']}",
                    )
                elif node["kind"] == "artifact":
                    with context.locks["publish"]:
                        dataset.ensure_root_manifest(work_output, game_id, context.source_fingerprint, plan.get("game"))
                        _publish_artifact(context, node, Path(staging))
                    _record_failure(plan, output, f"map-artifact:{node['artifact']['kind']}:{node['artifact']['id']}", None)
                    emit(
                        "section-complete",
                        key=f"map-artifact:{node['artifact']['kind']}:{node['artifact']['id']}",
                        message=f"Imported map-artifact:{node['artifact']['kind']}:{node['artifact']['id']}",
                    )
                elif node["kind"] == "artifact-part":
                    pass  # Small caves were written into the grid staging folder.
                elif node["kind"] == "intermediate":
                    pass
                results[node_id] = "done"
                progress.update(node_id, "done", 1.0)
            except BaseException as error:  # noqa: BLE001 - reported per node
                results[node_id] = "failed"
                detail = "".join(
                    traceback.format_exception(type(error), error, error.__traceback__)
                ).strip()
                message = str(error) or type(error).__name__
                errors[node_id] = message
                progress.update(node_id, "failed")
                print(f"Failed Import: {node_id}: {message}", flush=True)
                print(detail, flush=True)
                if node["kind"] == "section":
                    _record_failure(plan, output, node["section"], message)
                    emit("section-failed", key=node["section"], message=f"Failed Import: {node['section']}: {message}", detail=detail)
                elif node["kind"] == "artifact":
                    key = f"map-artifact:{node['artifact']['kind']}:{node['artifact']['id']}"
                    _record_failure(plan, output, key, message)
                    emit("section-failed", key=key, message=f"Failed Import: {key}: {message}", detail=detail)
                else:
                    emit("section-failed", key=node_id, message=f"Failed Import: {node_id}: {message}", detail=detail)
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
                    futures[pool.submit(execute, node)] = node["id"]
                if not futures:
                    for node_id in pending:
                        blockers = [
                            dep
                            for dep in by_id[node_id]["depends_on"]
                            if dep not in results
                        ]
                        results[node_id] = "failed"
                        errors[node_id] = (
                            "Unschedulable import plan: waiting on "
                            + ", ".join(blockers or ["unknown dependency"])
                        )
                        progress.update(node_id, "failed")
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
        if staging_dataset is not None:
            if failed_sections or failed_artifacts:
                shutil.rmtree(staging_dataset, ignore_errors=True)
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
        else:
            with context.locks["publish"]:
                dataset.compose_view(output, registry)
        context.succeeded = not failed_sections and not failed_artifacts
        return {
            "sections": expanded["sections"],
            "artifacts": expanded["artifacts"],
            "failed_sections": failed_sections,
            "failed_artifacts": failed_artifacts,
            "errors": errors,
        }
    finally:
        context.close()


def run_delete(plan: dict, registry: Registry) -> dict:
    game_id = plan["game_id"]
    output = Path(plan["output"]).expanduser().resolve()
    expanded = registry.expand_selection(plan, game_id, include_requires=False)
    gate = dataset.gate(output, game_id)
    if gate in ("repair", "future"):
        raise ValueError(f"Imported data is {gate}; delete is unavailable")
    if gate == "ready":
        dataset.delete_sections(output, expanded["sections"], registry)
        for key in expanded["sections"]:
            _record_failure(plan, output, key, None)
    # Deleting a mesh/grid also deletes dependent mapping/mesh-depth;
    # deleting palette keeps mappings (unusable until palette returns).
    entries = list(expanded["artifacts"])
    base = output / "map-artifacts"
    for entry in list(entries):
        if entry["kind"] == "mesh":
            entries.append({"kind": "mapping", "id": entry["id"]})
            depth = base / "mesh-depth"
            if depth.is_dir():
                for folder in depth.glob(entry["id"] + "--*"):
                    entries.append({"kind": "mesh-depth", "id": entry["id"], "grid_id": folder.name.split("--", 1)[1]})
        if entry["kind"] == "grids":
            depth = base / "mesh-depth"
            if depth.is_dir():
                for folder in depth.glob("*--" + entry["id"]):
                    entries.append({"kind": "mesh-depth", "id": folder.name.split("--", 1)[0], "grid_id": entry["id"]})
    expanded["artifacts"] = entries
    for entry in entries:
        base = output / "map-artifacts"
        kind, identity = entry["kind"], entry["id"]
        folder = {
            "palette": base / "palette",
            "grids": base / "grids" / identity,
            "mesh": base / "meshes" / identity,
            "mapping": base / "mappings" / identity,
            "mesh-depth": base / "mesh-depth" / f"{identity}--{entry.get('grid_id')}",
        }[kind]
        if folder.exists():
            trash = folder.with_name(folder.name + f".delete-{uuid.uuid4().hex}")
            dataset.replace_with_retry(folder, trash)
            shutil.rmtree(trash, ignore_errors=True)
        _record_failure(plan, output, f"map-artifact:{kind}:{identity}", None)
    if gate == "ready":
        dataset.compose_view(output, registry)
    emit("complete", stage="Deleted", message="Deleted")
    return expanded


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
            if result["failed_sections"] or result["failed_artifacts"]:
                emit(
                    "error",
                    stage="Import failed",
                    message="Some import sections failed: "
                    + "; ".join(
                        f"{key}: {result['errors'].get('section:' + key, 'failed')}"
                        for key in result["failed_sections"]
                    )
                    + ("; " if result["failed_sections"] and result["failed_artifacts"] else "")
                    + "; ".join(
                        f"{a['kind']}:{a['id']}: "
                        + result["errors"].get(
                            f"artifact:{a['kind']}:{a['id']}", "failed"
                        )
                        for a in result["failed_artifacts"]
                    ),
                    detail=json.dumps(result["errors"], indent=2),
                )
                return 1
            emit("complete", stage="Import complete", message="Import complete")
            return 0
        if action == "delete":
            run_delete(plan, registry)
            return 0
        if action == "status":
            output = Path(plan["output"]).expanduser().resolve()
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
            message=str(error),
            detail=traceback.format_exc(),
        )
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
