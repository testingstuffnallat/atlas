#!/usr/bin/env python3
"""Stream the selected game's LOD0 terrain through both map rasterizers.

A bounded set of isolated mesh workers overlaps generation with consumption.
Each worker may retain a small bounded number of prefetched batches, so one
slow batch at the head of the deterministic consumption order does not idle
every other worker and consumer. Consumption itself stays in the original
sorted source order: the coordinator dispatches batches in that order, up to
a bounded pipeline of unacknowledged batches per consumer, and each consumer
acknowledges in FIFO order. A batch file is unlinked and its mesher credited
only once every consumer has acknowledged that batch. No game assemblies are
copied. The caller owns staging/activation; failures never touch the active
data cache.
"""

from __future__ import annotations
import argparse
from collections import deque
import concurrent.futures
import json
import os
from pathlib import Path
import queue
import random
import re
import shutil
import subprocess
import tempfile
import threading
import time
import zlib
from fs_utils import clear_directory, ensure_dir, exclusive_lock, format_child_status, is_transient_child_failure, normalize_command, normalize_env, popen_child

# Unconsumed batches retained per mesher worker, including the batch being
# consumed. One batch gave no slack for the large batch-to-batch variance in
# meshing time: a slow head batch stalled the consumers while the other
# workers sat blocked after their single next batch. Three keeps temporary
# geometry bounded by three files per worker while hiding that variance.
PREFETCH_BATCHES = 3
# Batches dispatched to each consumer before its oldest acknowledgement is
# required. Serial dispatch made the coordinator wait for the slowest
# consumer on every batch, so a consumer that finished early sat idle while
# the coordinator was still collecting acknowledgements, and every dispatch
# paid a full round trip. Twelve in flight hides that latency and the
# batch-to-batch variance in consumer time (a dense 160m batch can take
# orders of magnitude longer than an empty one), while the lines
# themselves are tiny next to the pipe buffer. The same batches go to
# every consumer, so this also bounds batches awaiting full
# acknowledgement; the mesher prefetch bound above still caps how many
# can exist at all.
CONSUMER_PIPELINE_BATCHES = 12
# Detail-tile compression used to run serially in the coordinator, idling the
# consumers and delaying the mesher credit for that batch. zlib releases the
# GIL while deflating, so a small pool overlaps it with the next batches.
# Compression is submitted as soon as the view builder acknowledges a batch,
# without waiting for the other consumers. Pending (submitted, unfinished)
# tiles are bounded, and dispatch pauses while that many tiles are already
# awaiting or undergoing compression, so uncompressed tile disk use stays
# bounded by the pending limit plus one pipeline of in-flight batches.
# Four workers: logged compression summed 64s (Mac) / 106s (Windows) of
# CPU over a 192s / 399s terrain stage. Two threads finish that inside
# the stage on average, but dense-batch tiles are far larger than the
# average and the pending bound below pauses dispatch while the backlog
# is full, so the extra threads keep compression off the critical path
# in dense stretches; they idle whenever there is nothing to compress.
COMPRESSION_WORKERS = 4
COMPRESSION_PENDING = 16
# Progress lines are parsed by the importer to update its UI. Printing one
# per batch cost a flush and a parse per batch for no visible gain, so count
# every completed batch but print at most about four lines a second, plus
# the first and the final count.
PROGRESS_INTERVAL_SECONDS = 0.25
# If no mesher batch, consumer acknowledgement or compression completion
# arrives for this long, log the coordinator state (dispatched/completed,
# per-consumer outstanding acknowledgements, per-worker ready batches,
# compression backlog) instead of sitting silent. A terrain stage that
# stalls then names what it is waiting on in the import log.
STALL_REPORT_SECONDS = 30.0


def compress_tile(tile):
    """Compress one detail tile in place; byte-identical to the serial form."""
    started = time.perf_counter()
    target = tile.with_suffix(".bin.z")
    compressor = zlib.compressobj(1)
    with tile.open("rb") as source, target.open("wb") as compressed:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            compressed.write(compressor.compress(block))
        compressed.write(compressor.flush())
    tile.unlink()
    return time.perf_counter() - started


def default_workers(cpu_count=None):
    """Mesher workers by default: CPUs minus two, capped at eight.

    Logged Mac full terrain (M2 Pro): mesher production summed 707s of
    CPU and the view consumer gated consumption at 172s of a 192s stage
    with eight meshers. Cutting meshers to half the CPUs made production
    itself the gate (707s over five workers is a 141s floor before
    head-of-line variance in dense batches, where round-robin dispatch
    waits on the slowest shard), and the following run's terrain stage
    ran several times slower in dense stretches. Eight meshers bound
    production at ~88s, under the consumer gate; meshers block on
    prefetch credits whenever consumers fall behind, so the apparent
    oversubscription costs little. Mirrored in importer/import_game.py;
    keep the two in step.
    """
    cpu = cpu_count if cpu_count is not None else (os.cpu_count() or 2)
    return min(8, max(1, cpu - 2))


def default_view_threads(cpu_count=None, workers=None):
    """Detail-tile worker threads for the view builder.

    Two on a 10-12 CPU machine: tile building was roughly half of the
    view consumer's 172s logged service, so two workers take it off the
    gate while the overview thread keeps consuming in order. The mesher
    count does not reduce this: meshers block on credits when consumers
    lag, and starving the gating consumer to feed producers that are
    already ahead only lengthens the stage.
    """
    cpu = cpu_count if cpu_count is not None else (os.cpu_count() or 2)
    return min(3, max(1, cpu // 5))


def line_reader(process, messages):
    """Drain child output without blocking the other child or the UI's cancellation."""
    try:
        for line in process.stdout:
            messages.put((time.perf_counter(), line))
    finally:
        messages.put((time.perf_counter(), None))


def receive(process, messages):
    """Return (record, arrival time); record is None at clean end of stream."""
    arrived, line = messages.get()
    if line is None:
        if process.wait():
            error = RuntimeError(
                f"Terrain helper failed ({format_child_status(process.returncode)}); see the import log above."
            )
            error.child_returncode = process.returncode
            raise error
        return None, arrived
    try:
        return json.loads(line), arrived
    except json.JSONDecodeError as error:
        raise RuntimeError(
            "Unexpected terrain helper output: " + line.strip()
        ) from error


GRID_RESOLUTIONS = (1024, 2048, 4096)
MESH_DETAILS = (4, 2, 1, 0.5, 1 / 3, 0.25)


def parse_outputs(args):
    """Grid/mesh consumer outputs for one source triangle generation.

    Legacy single-output form: ``--output`` plus ``--resolution`` and
    ``--mesh-detail``. Multi-output form repeats ``--grid-output
    ID:RESOLUTION:PATH`` and ``--mesh-output ID:DETAIL:PATH`` (DETAIL
    ``none`` for an overview-only mesh); every consumer reads the same
    mesher batches, so several resolutions/details share one terrain
    generation instead of remeshing per output. Paths may contain
    colons (Windows drives): only the first two fields split.
    """
    grids, meshes = [], []
    for raw in getattr(args, "grid_output", None) or []:
        parts = str(raw).split(":", 2)
        if len(parts) != 3 or not parts[0] or not parts[2]:
            raise ValueError("Invalid --grid-output: " + str(raw))
        identity, resolution, path = parts
        resolution = int(resolution)
        if resolution not in GRID_RESOLUTIONS:
            raise ValueError("Invalid grid resolution: " + str(raw))
        grids.append(
            {"id": identity, "resolution": resolution, "path": Path(path)}
        )
    for raw in getattr(args, "mesh_output", None) or []:
        parts = str(raw).split(":", 2)
        if len(parts) != 3 or not parts[0] or not parts[2]:
            raise ValueError("Invalid --mesh-output: " + str(raw))
        identity, detail, path = parts
        detail = None if detail == "none" else float(detail)
        if detail is not None and not any(
            abs(detail - allowed) < 1e-9 for allowed in MESH_DETAILS
        ):
            raise ValueError("Invalid mesh detail: " + str(raw))
        meshes.append({"id": identity, "detail": detail, "path": Path(path)})
    if not grids and not meshes:
        if getattr(args, "depth_rasterizer", None) or getattr(
            args, "cave_rasterizer", None
        ):
            grids.append(
                {
                    "id": "legacy",
                    "resolution": getattr(args, "resolution", 2048),
                    "path": Path(args.output),
                }
            )
        if getattr(args, "view_builder", None):
            meshes.append(
                {
                    "id": "legacy",
                    "detail": getattr(args, "mesh_detail", None),
                    "path": Path(args.output),
                }
            )
    for outputs, kind in ((grids, "grid"), (meshes, "mesh")):
        ids = [output["id"] for output in outputs]
        if len(ids) != len(set(ids)):
            raise ValueError(f"Duplicate {kind} output id")
        paths = [str(output["path"]) for output in outputs]
        if len(paths) != len(set(paths)):
            raise ValueError(f"Duplicate {kind} output path")
    explicit_grids = [output for output in grids if output["id"] != "legacy"]
    if explicit_grids and not (
        getattr(args, "depth_rasterizer", None)
        and getattr(args, "cave_rasterizer", None)
    ):
        raise ValueError("Grid outputs need depth and cave rasterizers")
    if meshes and not getattr(args, "view_builder", None):
        raise ValueError("Mesh outputs need a view builder")
    return grids, meshes


def extract(args):
    # One terrain generation per work folder: two coordinators sharing
    # work/output would interleave batch files and detail tiles under
    # the same keys. The lock file sits beside the work folder, whose
    # contents are pruned by import cleanup; the OS releases the lock
    # if this process dies, so a retry is never blocked by its own
    # crashed predecessor. The importer additionally locks its whole
    # scratch folder, so this mainly guards standalone tool runs.
    work = Path(args.work)
    with exclusive_lock(work.with_name(work.name + ".lock")):
        for attempt in range(1, 5):
            started = time.monotonic()
            try:
                return _extract_locked(args)
            except Exception as error:
                returncode = getattr(error, "child_returncode", None)
                if returncode is None:
                    match = re.search(r"\(exit (-?\d+|0x[0-9a-fA-F]+)\)", str(error))
                    if match:
                        returncode = int(match.group(1), 0)
                # A pipeline child cannot be respawned mid-stream, but
                # the whole extraction is rerun-safe: mesh3d is cleared
                # at start and grid outputs are cleared below.  Only
                # retry a transient startup death, never a long run.
                if (
                    attempt >= 4
                    or time.monotonic() - started > 30
                    or not is_transient_child_failure(returncode=returncode)
                ):
                    raise
                print(
                    "terrain helper died during Windows startup "
                    f"({format_child_status(returncode)}); retrying "
                    f"({attempt + 1}/4)",
                    flush=True,
                )
                grids, meshes = parse_outputs(args)
                mesh_paths = {str(output["path"]) for output in meshes}
                for output in grids:
                    path = output["path"]
                    if not path.is_dir():
                        continue
                    for child in path.iterdir():
                        if str(path) in mesh_paths and child.name == "mesh3d":
                            continue
                        if child.is_dir() and not child.is_symlink():
                            shutil.rmtree(child, ignore_errors=True)
                        else:
                            child.unlink(missing_ok=True)
                time.sleep((2 ** (attempt - 1)) + random.uniform(0, 0.5))


def _extract_locked(args):
    ensure_dir(args.work, parents=True, exist_ok=True)
    ensure_dir(args.output, parents=True, exist_ok=True)
    grid_outputs, mesh_outputs = parse_outputs(args)
    for output in grid_outputs:
        ensure_dir(output["path"], parents=True, exist_ok=True)
    for output in mesh_outputs:
        ensure_dir(output["path"], parents=True, exist_ok=True)
        # The viewing mesh is this run's owned output. A failed or
        # cancelled import retains the build tree, so detail tiles from
        # that attempt are still here on retry; the view builder rightly
        # rejects a tile key that already exists in its output, which
        # turned every retry into a duplicate-tile failure. Start from
        # an empty mesh3d instead of resuming into partial tiles whose
        # completeness nothing recorded.
        clear_directory(output["path"] / "mesh3d")
    children = []
    receivers = []
    generators = []
    forwarders = []
    stopping = threading.Event()
    started = time.perf_counter()
    env = dict(os.environ, DOTNET_ROLL_FORWARD="Major")
    timings = dict(
        startup_seconds=0.0,
        mesher_wait_seconds=0.0,
        consumer_wait_seconds=0.0,
        compression_seconds=0.0,
        compression_wait_seconds=0.0,
        finalize_seconds=0.0,
    )
    consumer_service = {}
    compression_pool = None
    compression_lock = threading.Lock()
    compression_errors = []
    compression_pending = 0
    compression_tiles = 0
    # One event queue for the coordinator: mesher batches, consumer
    # acknowledgements and compression completions all arrive here, so the
    # coordinator never blocks on one child while another needs service
    # (an acknowledgement that would credit a mesher, submit compression
    # or free a pipeline slot). Forwarder threads below feed it; the
    # coordinator is the only thread that dispatches, unlinks, credits or
    # counts, which keeps those steps in deterministic order.
    events = queue.Queue()
    stop_forwarding = object()

    def compression_done(future):
        nonlocal compression_pending
        with compression_lock:
            compression_pending -= 1
            try:
                seconds = future.result()
            except Exception as error:
                compression_errors.append(error)
            else:
                timings["compression_seconds"] += seconds
        events.put(("compression",))

    def check_compression():
        with compression_lock:
            error = compression_errors[0] if compression_errors else None
        if error is not None:
            raise RuntimeError(
                "Terrain detail tile compression failed."
            ) from error

    def start(command):
        process = popen_child(
            normalize_command([str(v) for v in command]),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=None,
            text=True,
            encoding="utf-8",
            env=normalize_env(env),
            bufsize=1,
        )
        children.append(process)
        messages = queue.Queue()
        threading.Thread(
            target=line_reader, args=(process, messages), daemon=True
        ).start()
        return process, messages

    def receive_batches(generator):
        """Grant mesher credits ahead of consumption, up to the prefetch bound.

        Records are queued per worker; the coordinator still consumes them in
        round-robin (original sorted) order, so floating-point sums, vertex
        IDs and triangle ordering are unchanged. The interval between a
        credit and the next record is that worker's production time for one
        batch, excluding time spent blocked on backpressure.
        """
        credit_at = generator["spawned_at"]
        try:
            while True:
                record, arrived = receive(generator["process"], generator["messages"])
                if record is None:
                    generator["queue"].put(None)
                    return
                produced = arrived - credit_at
                generator["production_seconds"] += produced
                generator["slowest_batch_seconds"] = max(
                    generator["slowest_batch_seconds"], produced
                )
                with generator["condition"]:
                    generator["unconsumed"] += 1
                    generator["queue"].put((record, arrived))
                    while (
                        generator["unconsumed"] >= PREFETCH_BATCHES
                        and not stopping.is_set()
                    ):
                        generator["condition"].wait()
                if stopping.is_set():
                    return
                try:
                    generator["process"].stdin.write("next\n")
                    generator["process"].stdin.flush()
                except OSError as error:
                    # The mesher died between batches; on Windows the
                    # write surfaces as OSError (errno 22) before the
                    # exit is observed on its output stream.
                    raise RuntimeError(
                        "Terrain helper failed (stopped accepting "
                        f"batch credits: {error}); see the import log above."
                    ) from error
                credit_at = time.perf_counter()
        except Exception as error:  # surfaced to the coordinator in batch order
            if not stopping.is_set():
                generator["queue"].put(error)

    def forward_batches(index, generator):
        """Relay one mesher's records to the coordinator, in production order."""
        while True:
            item = generator["queue"].get()
            if item is stop_forwarding:
                return
            events.put(("batch", index, item))
            if item is None or isinstance(item, Exception):
                return

    def forward_acks(name, process, messages):
        """Relay one consumer's acknowledgements to the coordinator, FIFO."""
        try:
            while True:
                reply, arrived = receive(process, messages)
                events.put(("ack", name, reply, arrived))
                if reply is None:
                    return
        except Exception as error:
            events.put(("consumer-error", name, error))

    temporary_context = tempfile.TemporaryDirectory(
        prefix="full-terrain-", dir=args.work
    )
    try:
        temporary = Path(temporary_context.name).resolve()
        compression_workers = getattr(
            args, "compression_workers", COMPRESSION_WORKERS
        )
        detailed_meshes = [
            output for output in mesh_outputs if output["detail"] is not None
        ]
        if detailed_meshes:
            compression_pool = concurrent.futures.ThreadPoolExecutor(
                max_workers=compression_workers
            )
        planned_workers = (
            min(getattr(args, "workers", 1), len(args.batch.split(";")))
            if args.batch
            else getattr(args, "workers", 1)
        )
        view_threads = getattr(args, "view_threads", None)
        if view_threads is None:
            view_threads = (
                default_view_threads(workers=planned_workers)
                if detailed_meshes
                else 0
            )
        # Share the view-builder thread budget across mesh outputs so
        # selecting more details does not oversubscribe the machine.
        per_view_threads = (
            max(1, view_threads // len(detailed_meshes))
            if detailed_meshes and view_threads
            else view_threads
        )
        consumers = []
        mesh_by_consumer = {}
        for output in grid_outputs:
            for name, binary in (
                ("depth", args.depth_rasterizer),
                ("cave", args.cave_rasterizer),
            ):
                if not binary:
                    continue
                consumer = (
                    name if output["id"] == "legacy"
                    else f"{name}:{output['id']}"
                )
                process, messages = start(
                    [
                        binary, "-", args.tags, output["path"],
                        output["resolution"],
                    ]
                )
                consumers.append((consumer, process, messages))
                consumer_service[consumer] = 0.0
        for output in mesh_outputs:
            consumer = (
                "view" if output["id"] == "legacy"
                else f"view:{output['id']}"
            )
            mesh_by_consumer[consumer] = output
            command = [
                args.view_builder, "-", output["path"] / "mesh3d", "8"
            ]
            if output["detail"] is not None:
                command += [
                    "--tiles",
                    output["path"] / "mesh3d" / "tiles",
                    "--detail",
                    output["detail"],
                    "--threads",
                    per_view_threads,
                ]
            process, messages = start(command)
            consumers.append((consumer, process, messages))
            consumer_service[consumer] = 0.0
        for name, process, messages in consumers:
            forwarder = threading.Thread(
                target=forward_acks, args=(name, process, messages), daemon=True
            )
            forwarder.start()
            forwarders.append(forwarder)
        workers = planned_workers
        for worker in range(workers):
            folder = temporary if workers == 1 else temporary / f"worker-{worker}"
            ensure_dir(folder, exist_ok=True)
            command = [
                args.dotnet,
                args.helper,
                args.game,
                folder,
                args.metadata,
                "--stream",
            ]
            if workers > 1:
                command.append(f"--shard={worker}/{workers}")
            if args.batch:
                command.append(args.batch)
            generator, messages = start(command)
            entry = dict(
                process=generator,
                messages=messages,
                folder=folder,
                queue=queue.Queue(),
                condition=threading.Condition(),
                unconsumed=0,
                triangles=0,
                spawned_at=time.perf_counter(),
                production_seconds=0.0,
                slowest_batch_seconds=0.0,
            )
            generators.append(entry)
            receiver = threading.Thread(
                target=receive_batches, args=(entry,), daemon=True
            )
            receiver.start()
            receivers.append(receiver)
            forwarder = threading.Thread(
                target=forward_batches, args=(worker, entry), daemon=True
            )
            forwarder.start()
            forwarders.append(forwarder)

        # Coordinator state. `ready` holds produced-but-undispatched batches
        # per mesher; dispatch follows the round-robin cursor exactly as the
        # serial coordinator did. `in_flight` holds dispatched batches until
        # every consumer has acknowledged them; `expected` is each
        # consumer's FIFO of batches it still owes an acknowledgement for,
        # so an acknowledgement is always matched to that consumer's oldest
        # outstanding batch.
        ready = [deque() for _ in generators]
        finished_workers = set()
        next_worker = 0
        in_flight = {}
        expected = {name: deque() for name, _, _ in consumers}
        consumers_eof = set()
        last_ack_at = {}
        awaiting_tiles = deque()
        # Detail-tile identity is the batch file stem, shared across
        # every mesher shard: two batches with one stem (or stems that
        # differ only by case, on case-insensitive filesystems) would
        # write one tile file and duplicate the index key. The view
        # builder rejects that too, but only after consuming the batch;
        # naming the key and worker here identifies the mesher output
        # at fault. Untiled runs write no per-batch files, so stems may
        # repeat there.
        seen_tile_keys = set()
        total_batches = None
        count = triangles = 0
        dispatched = 0
        last_progress_at = None
        last_progress_count = 0

        def compression_backlog():
            with compression_lock:
                pending = compression_pending
            return pending + len(awaiting_tiles)

        def pump_compression():
            """Submit awaiting tiles while the pending bound allows."""
            nonlocal compression_pending
            while awaiting_tiles:
                with compression_lock:
                    if compression_pending >= COMPRESSION_PENDING:
                        return
                    compression_pending += 1
                    tile = awaiting_tiles.popleft()
                try:
                    future = compression_pool.submit(compress_tile, tile)
                except Exception:
                    with compression_lock:
                        compression_pending -= 1
                    raise
                future.add_done_callback(compression_done)

        def print_progress(force=False):
            nonlocal last_progress_at, last_progress_count
            now = time.perf_counter()
            if last_progress_count == count and last_progress_at is not None:
                return
            if (
                not force
                and last_progress_at is not None
                and now - last_progress_at < PROGRESS_INTERVAL_SECONDS
            ):
                return
            print(
                json.dumps(
                    dict(
                        stage="full-terrain",
                        batch=count,
                        batches=total_batches,
                        triangles=triangles,
                        workers=workers,
                    )
                ),
                flush=True,
            )
            last_progress_at = now
            last_progress_count = count

        def get_event():
            """Next coordinator event, reporting stalls instead of silence."""
            while True:
                try:
                    return events.get(timeout=STALL_REPORT_SECONDS)
                except queue.Empty:
                    outstanding = ", ".join(
                        f"{name}={len(expected[name])}"
                        for name, _, _ in consumers
                    )
                    ready_counts = ",".join(
                        str(len(queue_)) for queue_ in ready
                    )
                    print(
                        json.dumps(
                            dict(
                                stage="full-terrain-stall",
                                message=(
                                    "Full terrain waiting: "
                                    f"completed={count}/{total_batches} "
                                    f"dispatched={dispatched} "
                                    f"in-flight={len(in_flight)} "
                                    f"next-worker={next_worker} "
                                    f"ready-per-worker=[{ready_counts}] "
                                    f"outstanding-acks[{outstanding}] "
                                    f"compression-backlog="
                                    f"{compression_backlog() if compression_pool is not None else 0}"
                                ),
                            )
                        ),
                        flush=True,
                    )

        def complete_batch(batch):
            """Unlink and credit a batch every consumer has acknowledged."""
            nonlocal count, triangles
            del in_flight[batch["sequence"]]
            check_compression()
            batch["mesh"].unlink()
            generator = generators[batch["worker"]]
            with generator["condition"]:
                generator["unconsumed"] -= 1
                generator["condition"].notify()
            count += 1
            triangles += batch["triangles"]
            print_progress(force=count == total_batches)

        def handle_event(event):
            nonlocal compression_tiles
            kind = event[0]
            if kind == "batch":
                _, index, item = event
                if isinstance(item, Exception):
                    raise item
                ready[index].append(item)
            elif kind == "compression":
                pump_compression()
                check_compression()
            elif kind == "consumer-error":
                raise event[2]
            elif kind == "ack":
                _, name, reply, arrived = event
                if reply is None:
                    # Clean exit (a nonzero exit raises in the forwarder).
                    # That is only a failure if batches are still owed or
                    # still to be dispatched; a consumer that acknowledged
                    # everything and exited while the last mesher
                    # end-of-stream records are still in transit has simply
                    # finalized early.
                    if (
                        expected[name]
                        or total_batches is None
                        or dispatched < total_batches
                    ):
                        raise RuntimeError(
                            f"Terrain consumer {name} exited before all batches "
                            "were acknowledged."
                        )
                    consumers_eof.add(name)
                    return
                if not expected[name]:
                    raise RuntimeError(
                        "Terrain rasterizer acknowledged a batch that was "
                        "not dispatched to it."
                    )
                batch = expected[name][0]
                if reply != {"consumed": str(batch["mesh"])}:
                    raise RuntimeError(
                        "Terrain rasterizer did not acknowledge the current batch."
                    )
                expected[name].popleft()
                batch["acknowledged"].add(name)
                # Service estimate for a single-threaded FIFO consumer: from
                # dispatch, or from its previous acknowledgement when this
                # batch was already queued behind that one. Summing plain
                # dispatch-to-ack latency would count queueing behind up to
                # a pipeline of earlier batches as service.
                service_from = max(
                    batch["dispatched_at"], last_ack_at.get(name, 0.0)
                )
                consumer_service[name] += arrived - service_from
                last_ack_at[name] = arrived
                if name in mesh_by_consumer and compression_pool is not None:
                    # The tile is complete once the view builder acks, even
                    # if the rasterizers are still on this batch; start
                    # compressing it now rather than at full acknowledgement.
                    tile = mesh_by_consumer[name]["path"] / "mesh3d" / "tiles" / (
                        batch["mesh"].stem + ".bin"
                    )
                    if tile.exists():
                        compression_tiles += 1
                        awaiting_tiles.append(tile)
                        pump_compression()
                if len(batch["acknowledged"]) == len(consumers):
                    complete_batch(batch)

        def advance_cursor():
            nonlocal next_worker
            while (
                next_worker is not None and next_worker in finished_workers
            ):
                next_worker = (next_worker + 1) % workers
                if len(finished_workers) == workers:
                    next_worker = None

        def settle_finished():
            """Consume end-of-stream heads that have reached the cursor."""
            nonlocal next_worker
            advance_cursor()
            while (
                next_worker is not None
                and ready[next_worker]
                and ready[next_worker][0] is None
            ):
                ready[next_worker].popleft()
                finished_workers.add(next_worker)
                next_worker = (next_worker + 1) % workers
                advance_cursor()

        def can_dispatch():
            settle_finished()
            return (
                next_worker is not None
                and bool(ready[next_worker])
                and len(in_flight) < CONSUMER_PIPELINE_BATCHES
                and (
                    compression_pool is None
                    or compression_backlog() < COMPRESSION_PENDING
                )
            )

        def dispatch_one():
            nonlocal dispatched, next_worker
            worker = next_worker
            record, _arrived = ready[worker].popleft()
            generator = generators[worker]
            mesh = Path(record["file"]).resolve()
            if (
                mesh.parent != generator["folder"]
                or mesh.suffix != ".atlasmesh"
                or not mesh.is_file()
            ):
                raise RuntimeError(
                    "Terrain mesher returned a file outside its temporary batch folder."
                )
            if compression_pool is not None:
                tile_key = mesh.stem.casefold()
                if tile_key in seen_tile_keys:
                    raise RuntimeError(
                        f"Duplicate terrain tile key {mesh.stem!r} from "
                        f"mesher worker {worker}; batch identities must "
                        "be unique across every shard."
                    )
                seen_tile_keys.add(tile_key)
            dispatched += 1
            batch = dict(
                sequence=dispatched,
                worker=worker,
                mesh=mesh,
                triangles=record["triangles"] - generator["triangles"],
                acknowledged=set(),
                dispatched_at=time.perf_counter(),
            )
            generator["triangles"] = record["triangles"]
            in_flight[dispatched] = batch
            for name, consumer, _ in consumers:
                expected[name].append(batch)
                try:
                    consumer.stdin.write(str(mesh) + "\n")
                    consumer.stdin.flush()
                except OSError as error:
                    # Consumer death races its acknowledgement stream:
                    # whichever is observed first reports it. On Windows
                    # writing to the dead consumer's stdin raises OSError
                    # (errno 22) instead of BrokenPipeError.
                    status = consumer.poll()
                    detail = (
                        f"exit {status}" if status is not None else str(error)
                    )
                    raise RuntimeError(
                        f"Terrain consumer {name} stopped accepting "
                        f"batches ({detail}); see the import log above."
                    ) from error
            next_worker = (worker + 1) % workers
            advance_cursor()
            if not consumers:
                complete_batch(batch)

        # First records carry each shard's batch count, needed for progress.
        # Workers keep producing into their prefetch queues during this wait,
        # and a consumer that dies meanwhile is reported here rather than
        # after dispatch has begun.
        while any(not ready[worker] for worker in range(workers)):
            handle_event(get_event())
        total_batches = sum(
            ready[worker][0][0]["batches"]
            for worker in range(workers)
            if ready[worker][0] is not None
        )
        for worker in range(workers):
            if ready[worker][0] is not None:
                timings["startup_seconds"] = max(
                    timings["startup_seconds"], ready[worker][0][1] - started
                )

        while True:
            check_compression()
            while can_dispatch():
                dispatch_one()
                check_compression()
            settle_finished()
            if next_worker is None and not in_flight:
                break
            # Blocked on the next event; attribute the wait to whatever is
            # actually gating dispatch, so the timing summary still names
            # the bottleneck. A full pipeline means consumers, a full
            # compression backlog with a batch ready means compression,
            # anything else means the head batch has not been meshed yet.
            if len(in_flight) >= CONSUMER_PIPELINE_BATCHES or next_worker is None:
                wait_field = "consumer_wait_seconds"
            elif (
                compression_pool is not None
                and compression_backlog() >= COMPRESSION_PENDING
                and ready[next_worker]
            ):
                wait_field = "compression_wait_seconds"
            else:
                wait_field = "mesher_wait_seconds"
            wait_started = time.perf_counter()
            event = get_event()
            timings[wait_field] += time.perf_counter() - wait_started
            handle_event(event)
        if count:
            print_progress(force=True)
        for receiver in receivers:
            receiver.join(timeout=5)
        for g in generators:
            if g["process"].stdin and not g["process"].stdin.closed:
                try:
                    g["process"].stdin.close()
                except OSError:
                    pass
        finalize_started = time.perf_counter()
        remaining = {name for name, _, _ in consumers} - consumers_eof
        for _, consumer, _ in consumers:
            try:
                consumer.stdin.close()
            except OSError:
                # A consumer that already exited is reported through its
                # acknowledgement stream below, with its exit status.
                pass
        # EOF asks each consumer to finalize its map arrays. Compression
        # completions may still arrive meanwhile; they are drained after.
        while remaining:
            event = get_event()
            if event[0] == "ack":
                _, name, reply, _arrived = event
                if reply is not None:
                    raise RuntimeError(
                        "Unexpected terrain rasterizer completion output."
                    )
                remaining.discard(name)
            elif event[0] == "consumer-error":
                raise event[2]
            elif event[0] == "batch" and isinstance(event[2], Exception):
                raise event[2]
            elif event[0] == "compression":
                pump_compression()
        timings["finalize_seconds"] = time.perf_counter() - finalize_started
        if count == 0:
            raise RuntimeError("No full-resolution terrain batches were extracted.")
        if compression_pool is not None:
            drain_started = time.perf_counter()
            while True:
                check_compression()
                pump_compression()
                with compression_lock:
                    pending = compression_pending
                if not awaiting_tiles and pending == 0:
                    break
                event = get_event()
                if event[0] == "batch" and isinstance(event[2], Exception):
                    raise event[2]
                if event[0] == "consumer-error":
                    raise event[2]
            timings["compression_wait_seconds"] += (
                time.perf_counter() - drain_started
            )
            compression_pool.shutdown(wait=True)
            compression_pool = None
            check_compression()
        for output in detailed_meshes:
            index_path = output["path"] / "mesh3d" / "index.json"
            index = json.loads(index_path.read_text(encoding="utf-8-sig"))
            for tile in index.get("tiles", []):
                tile["file"] += ".z"
                tile["compression"] = "zlib"
            index_path.write_text(
                json.dumps(index, separators=(",", ":")) + "\n", encoding="utf-8"
            )
        report = dict(
            source="CompiledOctreesCache",
            mesher="selected-game VoxelandChunk.BuildMesh",
            lod=0,
            voxel_metres=1,
            batches=count,
            triangles=triangles,
            resolution=(
                grid_outputs[0]["resolution"]
                if grid_outputs
                else getattr(args, "resolution", None)
            ),
            grid_outputs=[
                {"id": o["id"], "resolution": o["resolution"]}
                for o in grid_outputs
            ],
            mesh_outputs=[
                {"id": o["id"], "detail": o["detail"]} for o in mesh_outputs
            ],
            temporary_batches_retained=0,
            workers=workers,
            cpu_count=os.cpu_count(),
            prefetch_batches=PREFETCH_BATCHES,
            consumer_pipeline_batches=CONSUMER_PIPELINE_BATCHES,
            compression_workers=compression_workers,
            view_threads=view_threads,
            compression_pending=COMPRESSION_PENDING,
            mesher_production_seconds=sum(
                g["production_seconds"] for g in generators
            ),
            mesher_slowest_batch_seconds=max(
                (g["slowest_batch_seconds"] for g in generators), default=0.0
            ),
            consumer_service_seconds=consumer_service,
            compression_tiles=compression_tiles,
            processing_seconds=time.perf_counter() - started,
            **timings,
        )
        (args.output / "full-terrain-report.json").write_text(
            json.dumps(report, indent=2) + "\n", encoding="utf-8"
        )
        service = " ".join(
            f"{name}={seconds:.1f}s" for name, seconds in consumer_service.items()
        )
        print(
            json.dumps(
                dict(
                    stage="full-terrain-summary",
                    message=(
                        f"Full terrain timing: workers={workers} "
                        f"pipeline={CONSUMER_PIPELINE_BATCHES} "
                        f"startup={timings['startup_seconds']:.1f}s "
                        f"mesher-wait={timings['mesher_wait_seconds']:.1f}s "
                        f"mesher-production={report['mesher_production_seconds']:.1f}s "
                        f"consumer-wait={timings['consumer_wait_seconds']:.1f}s "
                        f"({service}) "
                        f"compression={timings['compression_seconds']:.1f}s "
                        f"compression-wait={timings['compression_wait_seconds']:.1f}s "
                        f"finalize={timings['finalize_seconds']:.1f}s "
                        f"total={report['processing_seconds']:.1f}s"
                    ),
                    **report,
                )
            ),
            flush=True,
        )
        return report
    finally:
        # These children inherit the import worker's process group. UI cancellation
        # terminates the entire group; ordinary exceptions are also cleaned up here.
        stopping.set()
        for g in generators:
            with g["condition"]:
                g["condition"].notify_all()
        for child in children:
            if child.poll() is None:
                child.kill()
        for child in children:
            child.wait()
            for stream in (child.stdin, child.stdout):
                if stream and not stream.closed:
                    try:
                        stream.close()
                    except OSError:
                        pass
        for receiver in receivers:
            receiver.join(timeout=5)
        # Receivers that stopped silently never queued an end marker; wake
        # their forwarders so no thread is left blocked on a dead queue.
        for g in generators:
            g["queue"].put(stop_forwarding)
        for forwarder in forwarders:
            forwarder.join(timeout=5)
        if compression_pool is not None:
            # Queued tiles are dropped; ones already compressing finish so
            # nothing is still writing into the staging output on return.
            compression_pool.shutdown(wait=True, cancel_futures=True)
            compression_pool = None
        # Windows cannot remove a batch while either native reader still has it open.
        temporary_context.cleanup()


def parser():
    result = argparse.ArgumentParser(description=__doc__)
    for name in (
        "game",
        "helper",
        "metadata",
        "tags",
        "output",
        "work",
        "depth-rasterizer",
        "cave-rasterizer",
    ):
        result.add_argument(
            "--" + name,
            type=Path,
            required=name not in ("depth-rasterizer", "cave-rasterizer"),
        )
    result.add_argument("--view-builder", type=Path)
    result.add_argument(
        "--mesh-detail",
        type=float,
        choices=(4, 2, 1, 0.5, 1 / 3, 0.25),
        help="Retain bounded source tiles at this clustering interval, alongside the 8m overview",
    )
    result.add_argument("--dotnet", required=True)
    result.add_argument(
        "--resolution", type=int, choices=(1024, 2048, 4096), default=2048
    )
    result.add_argument(
        "--workers",
        type=int,
        choices=range(1, 9),
        default=default_workers(),
        help="Isolated mesh workers; each retains a bounded prefetch queue (default: CPUs minus two, up to 8)",
    )
    result.add_argument(
        "--view-threads",
        type=int,
        choices=range(0, 9),
        help="Detail-tile worker threads in the view builder (default: CPUs divided by five, up to 3; 0 builds tiles serially)",
    )
    result.add_argument(
        "--compression-workers",
        type=int,
        choices=range(1, 9),
        default=COMPRESSION_WORKERS,
        help="Detail-tile compression threads (default: 4)",
    )
    result.add_argument(
        "--batch",
        help="Validate x,y,z batches separated by semicolons instead of the complete world",
    )
    result.add_argument(
        "--grid-output",
        action="append",
        default=[],
        metavar="ID:RESOLUTION:PATH",
        help="Grid consumer output; repeat to share one terrain generation",
    )
    result.add_argument(
        "--mesh-output",
        action="append",
        default=[],
        metavar="ID:DETAIL:PATH",
        help="Mesh consumer output; repeat to share one terrain generation",
    )
    return result


if __name__ == "__main__":
    extract(parser().parse_args())
