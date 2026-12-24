"""Import timing instrumentation for the copyable import log.

Records per-stage and per-tool durations (parallel stages individually) and
renders a plain-text summary block. Pure formatting/recording only: progress
JSON events stay owned by import_game.emit, so parsing is unaffected.
"""

import threading
import time
from contextlib import contextmanager


def format_elapsed(seconds):
    """Elapsed clock for log prefixes: 00:03:24 (hours may exceed 99)."""
    total = max(0, int(seconds))
    return f"{total // 3600:02d}:{total % 3600 // 60:02d}:{total % 60:02d}"


def format_duration(seconds):
    """Human duration: 0.4s, 12s, 3m 12s, 1h 04m."""
    seconds = max(0.0, float(seconds))
    if seconds < 10:
        return f"{seconds:.1f}s"
    if seconds < 60:
        return f"{seconds:.0f}s"
    if seconds < 3600:
        return f"{int(seconds // 60)}m {int(seconds % 60):02d}s"
    return f"{int(seconds // 3600)}h {int(seconds % 3600 // 60):02d}m"


class Timing:
    """Thread-safe duration recorder; stages run in parallel threads."""

    def __init__(self, clock=time.monotonic):
        self._clock = clock
        self.started = clock()
        self._lock = threading.Lock()
        self.records = []  # dicts: kind, name, duration, cached

    def elapsed(self):
        return self._clock() - self.started

    def record(self, kind, name, duration, cached=False):
        with self._lock:
            self.records.append(
                {
                    "kind": kind,
                    "name": name,
                    "duration": max(0.0, float(duration)),
                    "cached": bool(cached),
                }
            )

    @contextmanager
    def measure(self, kind, name, cached=False):
        started = self._clock()
        try:
            yield
        finally:
            self.record(kind, name, self._clock() - started, cached=cached)

    def stage_durations(self):
        """Aggregate stage durations by name for measured-size rows."""
        durations = {}
        cached = {}
        with self._lock:
            records = list(self.records)
        for record in records:
            if record["kind"] != "stage":
                continue
            durations[record["name"]] = durations.get(record["name"], 0.0) + record["duration"]
            cached[record["name"]] = cached.get(record["name"], False) or record["cached"]
        return durations, cached

    def summary_lines(self, total=None):
        if total is None:
            total = self.elapsed()
        with self._lock:
            records = list(self.records)
        stages = sorted(
            (r for r in records if r["kind"] == "stage"),
            key=lambda r: r["duration"],
            reverse=True,
        )
        # Aggregate repeated tool invocations (asset exports, schema runs)
        # so the slowest list names scripts, not every call.
        tools = {}
        for record in records:
            if record["kind"] != "tool":
                continue
            entry = tools.setdefault(
                record["name"], {"duration": 0.0, "calls": 0, "cached": 0}
            )
            entry["duration"] += record["duration"]
            entry["calls"] += 1
            entry["cached"] += 1 if record["cached"] else 0
        slowest = sorted(
            tools.items(), key=lambda item: item[1]["duration"], reverse=True
        )[:15]
        cached_stages = sum(1 for r in stages if r["cached"])
        lines = [
            "=== Import timing summary ===",
            f"Total importer time: {format_duration(total)}",
        ]
        if stages:
            lines.append("Stages, slowest first (parallel stages overlap):")
            for record in stages:
                suffix = " (cached, restored)" if record["cached"] else ""
                lines.append(
                    f"  {record['name']}: {format_duration(record['duration'])}{suffix}"
                )
            lines.append(
                f"Section cache: {cached_stages} restored, "
                f"{len(stages) - cached_stages} run"
            )
        if slowest:
            lines.append("Slowest tools/scripts, total time across calls:")
            for name, entry in slowest:
                calls = f" x{entry['calls']}" if entry["calls"] > 1 else ""
                cached = (
                    f", {entry['cached']} cached" if entry["cached"] else ""
                )
                lines.append(
                    f"  {name}: {format_duration(entry['duration'])}{calls}{cached}"
                )
        lines.append("=== End of import timing summary ===")
        return lines
