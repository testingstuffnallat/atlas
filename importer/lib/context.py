"""Execution context shared by single-purpose import scripts.

One context wraps one ``Importer`` (game discovery, tool
invocation, caches and the build tree) for the whole job.  Scripts
run in-process on orchestrator threads so named intermediates are
prepared once and shared through the build tree and on-disk caches,
instead of each script process repeating expensive extraction.
Each script still has exactly one purpose and writes only its own
staging output; the orchestrator owns publishing.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import uuid
import threading
from pathlib import Path
from types import SimpleNamespace

import fs_ops


class ImportCancelled(RuntimeError):
    """User cancellation: a distinct terminal outcome, never a
    Failed Import and never a failure record."""


class ImportContext:
    def __init__(self, plan: dict):
        self.plan = plan
        self.game_id = plan["game_id"]
        self.output = fs_ops.normalize_windows_path(Path(plan["output"]).expanduser().resolve())
        self.scratch = fs_ops.normalize_windows_path(Path(plan["scratch"]).expanduser().resolve())
        self.cancel_file = (
            fs_ops.normalize_windows_path(plan["cancel_file"]) if plan.get("cancel_file") else None
        )
        self._importer = None
        self._importer_lock = threading.Lock()
        self.locks = {
            name: threading.RLock()
            for name in (
                "build-data", "terrain-colours", "planning-context",
                "details-context", "builder-census", "model-cache",
                "world-catalog", "publish", "blueprint-evidence",
                "recipes-evidence", "events-evidence",
                "encyclopedia-evidence", "combined-document",
            )
        }
        self.state_lock = threading.RLock()
        self.combined_documents = {}
        self.terrain_streams = {}
        self._seeded = False
        self.succeeded = False
        self._progress_local = threading.local()
        self.source_fingerprint = plan.get("source_fingerprint") or ""

    @property
    def importer(self):
        with self._importer_lock:
            if self._importer is None:
                self._importer = self._make_importer()
            return self._importer

    def _make_importer(self):
        # Imported lazily: the orchestrator must be able to plan,
        # report status and delete without loading the extractor.
        import sys

        importer_dir = fs_ops.normalize_windows_path(Path(__file__).resolve().parents[1])
        if str(importer_dir) not in sys.path:
            sys.path.insert(0, str(importer_dir))
        import import_game

        tools = self.plan.get("tools") or {}
        args = SimpleNamespace(
            game=fs_ops.normalize_windows_path(self.plan["game"]),
            game_id=self.game_id,
            output=self.output,
            scratch=self.scratch,
            tool_config=fs_ops.normalize_windows_path(tools["tool_config"]) if tools.get("tool_config") else None,
            assetstudio=fs_ops.normalize_windows_path(tools["assetstudio"]) if tools.get("assetstudio") else None,
            dotnet=str(fs_ops.normalize_windows_path(tools["dotnet"])) if tools.get("dotnet") else None,
            schema_probe=fs_ops.normalize_windows_path(tools["schema_probe"]) if tools.get("schema_probe") else None,
            rasterizers=fs_ops.normalize_windows_path(tools["rasterizers"]) if tools.get("rasterizers") else None,
            terrain_probe=fs_ops.normalize_windows_path(tools["terrain_probe"]) if tools.get("terrain_probe") else None,
            cancel_file=self.cancel_file,
            terrain_source="full",
            terrain_resolution=4096,
            terrain_workers=self.plan.get("terrain_workers") or 4,
        )
        if args.tool_config and args.tool_config.is_file():
            config = json.loads(args.tool_config.read_text(encoding="utf-8-sig"))
            for key in ("assetstudio", "schema_probe", "rasterizers", "terrain_probe"):
                if getattr(args, key) is None and config.get(key):
                    setattr(args, key, fs_ops.normalize_windows_path(config[key]))
            if not args.dotnet:
                args.dotnet = str(fs_ops.normalize_windows_path(config["dotnet"])) if config.get("dotnet") else None
        importer = import_game.Importer(args)
        node_id = getattr(self._progress_local, "node_id", None)
        sink = getattr(self._progress_local, "sink", None)
        if node_id is not None and sink is not None:
            importer.set_progress_sink(node_id, sink)
        importer.start_monitor()
        if not self.source_fingerprint:
            self.source_fingerprint = hashlib.sha256(
                json.dumps(
                    getattr(importer, "source_groups", {}),
                    sort_keys=True,
                    default=str,
                ).encode()
            ).hexdigest()
        return importer

    def set_progress_sink(self, node_id: str, sink) -> None:
        self._progress_local.node_id = node_id
        self._progress_local.sink = sink
        if self._importer is not None:
            self._importer.set_progress_sink(node_id, sink)

    def clear_progress_sink(self) -> None:
        self._progress_local.node_id = None
        self._progress_local.sink = None
        if self._importer is not None:
            self._importer.clear_progress_sink()

    def close(self) -> None:
        # Cleanup must never mask the import result or a section
        # failure. Each step is best-effort and reported as a warning.
        importer, self._importer = self._importer, None
        if importer is None:
            return
        try:
            importer.stop_monitor()
        except Exception as error:  # noqa: BLE001 - cleanup warning
            print(f"Import cleanup warning: {error}", flush=True)
        if self.succeeded:
            try:
                # Retain reusable caches (including the shared model
                # cache); discard unrelated exports. Use the known
                # shared build path directly: thread-local importer
                # state is not reliable on the closing thread.
                import fs_ops

                fs_ops.cleanup_import_work(self.scratch, self.scratch / "build")
            except Exception as error:  # noqa: BLE001 - cleanup warning
                print(f"Import cleanup warning: {error}", flush=True)
        try:
            importer.close()
        except Exception as error:  # noqa: BLE001 - cleanup warning
            print(f"Import cleanup warning: {error}", flush=True)

    def check_cancel(self) -> None:
        if self.cancel_file and self.cancel_file.exists():
            raise ImportCancelled("Import cancelled")

    def staging(self, node_id: str) -> Path:
        safe = node_id.replace(":", "-").replace("/", "-")
        folder = self.scratch / "v2-staging" / safe
        if folder.exists():
            shutil.rmtree(folder)
        folder.mkdir(parents=True, exist_ok=True)
        return folder

    def seed_build_data(self) -> None:
        """Seed build/data once from current-generation sections only.

        Seeded files are evidence other sections join against, so a
        previous game/Atlas generation must never seed: only files
        owned by a section whose manifest matches this job's source
        fingerprint, game and registry code fingerprint are copied.
        Anything else is regenerated by the stage that needs it (or
        fails loudly), never silently joined and stamped current.
        """
        with self.locks["build-data"]:
            if self._seeded:
                return
            importer = self.importer
            data = importer.build / "data"
            data.mkdir(parents=True, exist_ok=True)
            if self.output.is_dir() and self.source_fingerprint:
                from . import dataset
                from .registry import Registry

                registry = Registry()
                for section in registry.sections_for_game(self.game_id):
                    manifest = dataset.section_manifest(self.output, section["key"])
                    if not manifest:
                        continue
                    expected_code = registry.scripts[section["script"]].get(
                        "code_fingerprint"
                    )
                    if (
                        manifest.get("game_id") != self.game_id
                        or manifest.get("source_fingerprint") != self.source_fingerprint
                        or manifest.get("code_fingerprint") != expected_code
                    ):
                        continue
                    folder = dataset.section_dir(self.output, section["key"])
                    for name in section["files"]:
                        source = folder / name
                        destination = data / name
                        if destination.exists() or not source.exists():
                            continue
                        if source.is_dir():
                            shutil.copytree(source, destination)
                        elif source.is_file():
                            shutil.copy2(source, destination)
            # Only a successful seed is remembered; a failed copy is
            # retried by the next stage instead of poisoning the job.
            self._seeded = True

    def copy_to_build_data(self, staging: Path, names) -> None:
        with self.locks["build-data"]:
            data = self.importer.build / "data"
            data.mkdir(parents=True, exist_ok=True)
            for name in names:
                source = Path(staging) / name
                destination = data / name
                if not source.exists():
                    continue
                # Atomic per name: a sibling section reading evidence
                # sees the old complete file or the new one, never a
                # mid-copy blend.
                temporary = data / f".{name}.tmp-{uuid.uuid4().hex}"
                try:
                    if source.is_dir():
                        shutil.copytree(source, temporary)
                    else:
                        shutil.copy2(source, temporary)
                    if destination.is_dir() and not destination.is_symlink():
                        shutil.rmtree(destination)
                    os.replace(temporary, destination)
                finally:
                    if temporary.is_dir() and not temporary.is_symlink():
                        shutil.rmtree(temporary, ignore_errors=True)
                    elif temporary.exists():
                        temporary.unlink(missing_ok=True)

    def intermediate_dir(self, intermediate_id: str) -> Path:
        folder = self.scratch / "intermediates" / intermediate_id
        folder.mkdir(parents=True, exist_ok=True)
        return folder
