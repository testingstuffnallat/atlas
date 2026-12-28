"""Validate the bounded mesher/rasterizer protocol without redistributing game fixtures."""

import argparse
import contextlib
import io
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch
import extract_full_terrain
from extract_full_terrain import extract


class FullTerrainTests(unittest.TestCase):
    def test_default_workers_leave_cores_for_consumers(self):
        expected = {1: 1, 2: 1, 3: 1, 4: 2, 6: 4, 8: 6, 10: 8, 12: 8, 32: 8}
        for cpu, workers in expected.items():
            self.assertEqual(extract_full_terrain.default_workers(cpu), workers)

    def test_default_view_threads_scale_with_cpus(self):
        # (cpu, meshers) -> tile workers; the mesher count does not
        # starve the gating view consumer.
        expected = {
            (4, 2): 1,
            (8, 6): 1,
            (10, 8): 2,
            (12, 8): 2,
            (16, 8): 3,
            (32, 8): 3,
        }
        for (cpu, workers), threads in expected.items():
            self.assertEqual(
                extract_full_terrain.default_view_threads(cpu, workers), threads
            )

    def options(self, root, bad=False):
        helper = root / "helper.py"
        helper.write_text("""import json,pathlib,sys
folder=pathlib.Path(sys.argv[2])
for i in range(2):
 assert len(list(folder.glob('*.atlasmesh')))<=3, 'Prefetch bound was exceeded'
 mesh=folder/f'batch-{i}.atlasmesh';mesh.write_bytes(b'test')
 print(json.dumps(dict(file=str(mesh),batch=i+1,batches=2,triangles=(i+1)*8)),flush=True)
 assert input()=='next'
""")
        consumer = root / "consumer"
        consumer.write_text(
            """import json,pathlib,sys
for line in sys.stdin:
 file=line.rstrip('\\n')
 assert pathlib.Path(file).is_file()
 print(json.dumps({'consumed':"""
            + ("'wrong-file'" if bad else "file")
            + """}),flush=True)
"""
        )
        consumer.chmod(0o755)
        return argparse.Namespace(
            work=root / "work",
            output=root / "output",
            dotnet=sys.executable,
            helper=helper,
            game=root,
            metadata=root / "metadata.json",
            tags=root / "tags.tsv",
            resolution=1024,
            batch=None,
            depth_rasterizer=consumer,
            cave_rasterizer=consumer,
        )

    def write_helper(self, args, batches):
        """Mesher stub producing `batches` batches per worker, in order."""
        args.helper.write_text(
            "import json,pathlib,sys\n"
            "folder=pathlib.Path(sys.argv[2])\n"
            f"for i in range({batches}):\n"
            " assert len(list(folder.glob('*.atlasmesh')))<=3, 'Prefetch bound was exceeded'\n"
            " mesh=folder/f'batch-{i}.atlasmesh'\n"
            " mesh.write_bytes((folder.name+'-'+str(i)).encode())\n"
            f" print(json.dumps(dict(file=str(mesh),batch=i+1,batches={batches},triangles=(i+1)*8)),flush=True)\n"
            " assert input()=='next'\n"
        )

    def launch_scripts(self, *scripts):
        """Popen stub running the named consumer scripts with this Python."""
        real_popen = subprocess.Popen
        names = {str(script) for script in scripts}

        def launch(command, **options):
            if command[0] in names:
                command = [sys.executable, *command]
            return real_popen(command, **options)

        return launch

    def test_each_batch_is_consumed_by_both_readers_then_removed(self):
        with tempfile.TemporaryDirectory() as folder:
            args = self.options(Path(folder))
            real_popen = subprocess.Popen

            def launch(command, **options):
                if command[0] == str(args.depth_rasterizer):
                    command = [sys.executable, *command]
                return real_popen(command, **options)

            with patch("extract_full_terrain.subprocess.Popen", side_effect=launch):
                report = extract(args)
            self.assertEqual(report["batches"], 2)
            self.assertEqual(report["triangles"], 16)
            self.assertEqual(report["prefetch_batches"], 3)
            self.assertEqual(report["consumer_pipeline_batches"], 12)
            self.assertEqual(report["compression_workers"], 4)
            self.assertEqual(report["compression_pending"], 16)
            for field in (
                "startup_seconds",
                "mesher_wait_seconds",
                "mesher_production_seconds",
                "consumer_wait_seconds",
                "compression_seconds",
                "finalize_seconds",
            ):
                self.assertGreaterEqual(report[field], 0)
            self.assertEqual(set(report["consumer_service_seconds"]), {"depth", "cave"})
            self.assertEqual(list(args.work.iterdir()), [])
            self.assertEqual(
                json.loads((args.output / "full-terrain-report.json").read_text()),
                report,
            )

    def test_stall_watchdog_reports_coordinator_state(self):
        # A consumer that stops acknowledging must produce a diagnostic
        # naming the outstanding state, not silent waiting.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            args = self.options(root)
            slow = root / "slow-consumer"
            slow.write_text(
                "import json,sys,time\n"
                "for line in sys.stdin:\n"
                " time.sleep(0.4)\n"
                " print(json.dumps({'consumed':line.rstrip(chr(10))}),flush=True)\n"
            )
            slow.chmod(0o755)
            args.depth_rasterizer = slow
            output = io.StringIO()
            with patch.object(
                extract_full_terrain, "STALL_REPORT_SECONDS", 0.05
            ), patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_scripts(slow, args.cave_rasterizer),
            ), contextlib.redirect_stdout(output):
                report = extract(args)
            self.assertEqual(report["batches"], 2)
            stalls = [
                json.loads(line)
                for line in output.getvalue().splitlines()
                if line.startswith("{")
                and json.loads(line).get("stage") == "full-terrain-stall"
            ]
            self.assertTrue(stalls, output.getvalue())
            self.assertIn("outstanding-acks[depth=", stalls[0]["message"])
            self.assertIn("completed=", stalls[0]["message"])

    def test_parallel_workers_are_bounded_and_keep_source_order(self):
        with tempfile.TemporaryDirectory() as folder:
            args = self.options(Path(folder))
            args.workers = 3
            trace = Path(folder) / "order.txt"
            text = args.depth_rasterizer.read_text().replace(
                " assert pathlib.Path(file).is_file()",
                " assert pathlib.Path(file).is_file()\n with pathlib.Path("
                + repr(str(trace))
                + ").open('a') as log:log.write(pathlib.Path(file).parent.name+'/'+pathlib.Path(file).name+'\\n')",
            )
            args.depth_rasterizer.write_text(text)
            args.cave_rasterizer = None
            real_popen = subprocess.Popen

            def launch(command, **options):
                if command[0] == str(args.depth_rasterizer):
                    command = [sys.executable, *command]
                return real_popen(command, **options)

            with patch("extract_full_terrain.subprocess.Popen", side_effect=launch):
                report = extract(args)
            self.assertEqual(report["batches"], 6)
            self.assertEqual(report["triangles"], 48)
            self.assertEqual(
                trace.read_text().splitlines(),
                [f"worker-{w}/batch-{i}.atlasmesh" for i in range(2) for w in range(3)],
            )
            self.assertEqual(list(args.work.iterdir()), [])

    def test_slow_head_batch_does_not_stop_other_workers_prefetching(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            args = self.options(root)
            args.workers = 2
            args.cave_rasterizer = None
            produced = root / "produced.txt"
            args.helper.write_text(
                "import json,pathlib,time,sys\n"
                "folder=pathlib.Path(sys.argv[2])\n"
                "for i in range(3):\n"
                " if folder.name=='worker-0' and i==1:time.sleep(0.8)\n"
                " mesh=folder/f'batch-{i}.atlasmesh';mesh.write_bytes(b'test')\n"
                f" pathlib.Path({str(produced)!r}).open('a').write(folder.name+'/'+str(i)+'\\n')\n"
                " print(json.dumps(dict(file=str(mesh),batch=i+1,batches=3,triangles=(i+1)*8)),flush=True)\n"
                " assert input()=='next'\n"
            )
            trace = root / "order.txt"
            text = args.depth_rasterizer.read_text().replace(
                " assert pathlib.Path(file).is_file()",
                " assert pathlib.Path(file).is_file()\n"
                " if file.replace(chr(92),'/').endswith('worker-1/batch-1.atlasmesh'):"
                f" assert 'worker-1/2' in pathlib.Path({str(produced)!r}).read_text(), 'Worker 1 did not prefetch past the slow head batch'\n"
                f" pathlib.Path({str(trace)!r}).open('a').write(pathlib.Path(file).parent.name+'/'+pathlib.Path(file).name+'\\n')",
            )
            args.depth_rasterizer.write_text(text)
            real_popen = subprocess.Popen

            def launch(command, **options):
                if command[0] == str(args.depth_rasterizer):
                    command = [sys.executable, *command]
                return real_popen(command, **options)

            with patch("extract_full_terrain.subprocess.Popen", side_effect=launch):
                report = extract(args)
            self.assertEqual(report["batches"], 6)
            self.assertEqual(
                trace.read_text().splitlines(),
                [f"worker-{w}/batch-{i}.atlasmesh" for i in range(3) for w in range(2)],
            )

    def detail_args(self, root, release=None, release_after=None):
        args = self.options(root)
        args.mesh_detail = 0.25
        args.cave_rasterizer = None
        args.depth_rasterizer = None
        builder = root / "builder"
        args.view_builder = builder
        builder.write_text(
            "import json,pathlib,sys\n"
            "out=pathlib.Path(sys.argv[2]);tiles=out/'tiles';tiles.mkdir(parents=True)\n"
            "records=[]\n"
            "for line in sys.stdin:\n"
            + (
                f" if records:pathlib.Path({str(release)!r}).touch()\n"
                if release and not release_after
                else ""
            )
            + " key=pathlib.Path(line.strip()).stem\n"
            " tile=tiles/(key+'.bin');tile.write_bytes(b'canonical mesh bytes')\n"
            " records.append(dict(key=key,file='tiles/'+key+'.bin'))\n"
            + (
                f" if len(records)>={release_after}:pathlib.Path({str(release)!r}).touch()\n"
                if release and release_after
                else ""
            )
            + " print(json.dumps({'consumed':line.strip()}),flush=True)\n"
            "(out/'index.json').write_text(json.dumps(dict(tiles=records)))\n"
        )
        return args, builder

    def launch_builder(self, builder):
        real_popen = subprocess.Popen

        def launch(command, **options):
            if command[0] == str(builder):
                command = [sys.executable, *command]
            return real_popen(command, **options)

        return launch

    def test_detail_tiles_are_compressed_with_identical_bytes(self):
        import zlib

        with tempfile.TemporaryDirectory() as folder:
            args, builder = self.detail_args(Path(folder))
            args.view_threads = 2
            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_builder(builder),
            ):
                report = extract(args)
            self.assertEqual(report["view_threads"], 2)
            self.assertEqual(report["compression_tiles"], 2)
            index = json.loads((args.output / "mesh3d/index.json").read_text())
            for tile in index["tiles"]:
                self.assertEqual(tile["compression"], "zlib")
                compressed = (args.output / "mesh3d" / tile["file"]).read_bytes()
                self.assertEqual(compressed, zlib.compress(b"canonical mesh bytes", 1))
            self.assertFalse(list((args.output / "mesh3d/tiles").glob("*.bin")))

    def test_stale_detail_tiles_from_interrupted_run_are_cleared(self):
        # A cancelled/failed import retains the build tree, partial
        # tiles included; retrying must not fail on the tile keys that
        # attempt already wrote, nor keep tiles this run never made.
        with tempfile.TemporaryDirectory() as folder:
            args, builder = self.detail_args(Path(folder))
            stale = args.output / "mesh3d/tiles"
            stale.mkdir(parents=True)
            (stale / "batch-0.bin.z").write_bytes(b"partial")
            (stale / "batch-99.bin.z").write_bytes(b"stale")
            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_builder(builder),
            ):
                report = extract(args)
            self.assertEqual(report["compression_tiles"], 2)
            self.assertFalse((stale / "batch-99.bin.z").exists())
            self.assertNotEqual(
                (stale / "batch-0.bin.z").read_bytes(), b"partial"
            )

    def test_duplicate_tile_key_across_workers_is_rejected_by_name(self):
        # Detail-tile identity is the batch stem across every shard;
        # two meshers returning one stem must fail naming the key,
        # not as an unexplained duplicate inside the view builder.
        with tempfile.TemporaryDirectory() as folder:
            args, builder = self.detail_args(Path(folder))
            args.workers = 2
            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_builder(builder),
            ):
                with self.assertRaisesRegex(
                    RuntimeError, "Duplicate terrain tile key 'batch-0'"
                ):
                    extract(args)

    def test_concurrent_generation_sharing_work_is_rejected(self):
        # Two coordinators sharing one work/output pair would
        # interleave tiles under the same keys; the second must fail
        # by name before touching the output.
        from fs_utils import exclusive_lock

        with tempfile.TemporaryDirectory() as folder:
            args, builder = self.detail_args(Path(folder))
            lock = args.work.with_name(args.work.name + ".lock")
            with exclusive_lock(lock):
                with self.assertRaisesRegex(RuntimeError, "already using"):
                    extract(args)

    def test_tile_compression_overlaps_next_batch_consumption(self):
        import time

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            release = root / "release-compression"
            args, builder = self.detail_args(root, release=release)
            real_compress = extract_full_terrain.compress_tile
            calls = []

            def blocking_compress(tile):
                calls.append(tile)
                if len(calls) == 1:
                    deadline = time.monotonic() + 10
                    while not release.exists():
                        if time.monotonic() > deadline:
                            raise AssertionError(
                                "Next batch was not consumed while compression ran"
                            )
                        time.sleep(0.01)
                return real_compress(tile)

            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_builder(builder),
            ), patch(
                "extract_full_terrain.compress_tile", side_effect=blocking_compress
            ):
                extract(args)
            self.assertEqual(len(calls), 2)
            self.assertFalse(list((args.output / "mesh3d/tiles").glob("*.bin")))

    def test_tile_compression_failure_aborts_and_cleans_up(self):
        with tempfile.TemporaryDirectory() as folder:
            args, builder = self.detail_args(Path(folder))
            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_builder(builder),
            ), patch(
                "extract_full_terrain.compress_tile",
                side_effect=OSError("disk full"),
            ):
                with self.assertRaisesRegex(RuntimeError, "compression failed"):
                    extract(args)
            self.assertEqual(list(args.work.iterdir()), [])

    def test_consumer_dispatch_pipelines_batches_in_fifo_order(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            args = self.options(root)
            args.workers = 4
            self.write_helper(args, 4)
            depth_trace = root / "depth-order.txt"
            cave_trace = root / "cave-order.txt"
            groups = root / "groups.txt"
            # Depth collects a full pipeline of dispatched batches before
            # acknowledging any of them; cave acknowledges immediately. The
            # first group must fill the pipeline without exceeding it, cave
            # must not be held up by depth, and the batch files must still
            # exist while depth's acknowledgements are outstanding.
            # Read stdin on a thread: select() only accepts sockets on
            # Windows, so it cannot wait on this pipe there.
            args.depth_rasterizer.write_text(
                "import json,pathlib,queue,sys,threading,time\n"
                f"trace=pathlib.Path({str(depth_trace)!r})\n"
                f"cave_trace=pathlib.Path({str(cave_trace)!r})\n"
                f"groups=pathlib.Path({str(groups)!r})\n"
                "lines=queue.Queue()\n"
                "def reader():\n"
                " for line in sys.stdin:lines.put(line.strip())\n"
                " lines.put('')\n"
                "threading.Thread(target=reader,daemon=True).start()\n"
                "def read_line(timeout):\n"
                " try:return lines.get(timeout=timeout)\n"
                " except queue.Empty:return None\n"
                "remaining=16\n"
                "while remaining:\n"
                " group=[]\n"
                " while len(group)<min(12,remaining):\n"
                "  line=read_line(10)\n"
                "  assert line,'Pipeline did not fill'\n"
                "  group.append(line)\n"
                " if remaining==16:\n"
                "  assert read_line(0.5) is None,'Dispatched beyond the pipeline bound'\n"
                "  deadline=time.monotonic()+10\n"
                "  while not cave_trace.exists() or len(cave_trace.read_text().splitlines())<12:\n"
                "   assert time.monotonic()<deadline,'Cave consumer was blocked by depth'\n"
                "   time.sleep(0.01)\n"
                "  assert all(pathlib.Path(f).is_file() for f in group),'Batch removed before every consumer acknowledged it'\n"
                " groups.open('a').write(str(len(group))+'\\n')\n"
                " for file in group:\n"
                "  path=pathlib.Path(file)\n"
                "  trace.open('a').write(path.parent.name+'/'+path.name+':'+path.read_text()+'\\n')\n"
                "  print(json.dumps({'consumed':file}),flush=True)\n"
                " remaining-=len(group)\n"
            )
            args.cave_rasterizer = root / "cave"
            args.cave_rasterizer.write_text(
                "import json,pathlib,sys\n"
                f"trace=pathlib.Path({str(cave_trace)!r})\n"
                "for line in sys.stdin:\n"
                " file=line.rstrip('\\n')\n"
                " path=pathlib.Path(file)\n"
                " trace.open('a').write(path.parent.name+'/'+path.name+'\\n')\n"
                " print(json.dumps({'consumed':file}),flush=True)\n"
            )
            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_scripts(
                    args.depth_rasterizer, args.cave_rasterizer
                ),
            ):
                report = extract(args)
            self.assertEqual(report["batches"], 16)
            self.assertEqual(report["triangles"], 128)
            self.assertEqual(groups.read_text().splitlines(), ["12", "4"])
            expected = [
                f"worker-{w}/batch-{i}.atlasmesh" for i in range(4) for w in range(4)
            ]
            self.assertEqual(cave_trace.read_text().splitlines(), expected)
            self.assertEqual(
                depth_trace.read_text().splitlines(),
                [
                    f"worker-{w}/batch-{i}.atlasmesh:worker-{w}-{i}"
                    for i in range(4)
                    for w in range(4)
                ],
            )
            self.assertEqual(list(args.work.iterdir()), [])

    def test_tile_compression_starts_on_view_acknowledgment(self):
        import zlib

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            args, builder = self.detail_args(root)
            # Depth withholds its first acknowledgement until the first
            # tile's compressed form appears, so compression must be
            # submitted on the view acknowledgement alone.
            tile = args.output / "mesh3d" / "tiles" / "batch-0.bin.z"
            args.depth_rasterizer = root / "depth"
            args.depth_rasterizer.write_text(
                "import json,pathlib,sys,time\n"
                f"tile=pathlib.Path({str(tile)!r})\n"
                "for line in sys.stdin:\n"
                " if not tile.exists():\n"
                "  deadline=time.monotonic()+10\n"
                "  while not tile.exists():\n"
                "   assert time.monotonic()<deadline,'Compression waited for every consumer'\n"
                "   time.sleep(0.01)\n"
                " print(json.dumps({'consumed':line.strip()}),flush=True)\n"
            )
            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_scripts(builder, args.depth_rasterizer),
            ):
                report = extract(args)
            self.assertEqual(report["compression_tiles"], 2)
            index = json.loads((args.output / "mesh3d/index.json").read_text())
            for entry in index["tiles"]:
                compressed = (args.output / "mesh3d" / entry["file"]).read_bytes()
                self.assertEqual(compressed, zlib.compress(b"canonical mesh bytes", 1))
            self.assertFalse(list((args.output / "mesh3d/tiles").glob("*.bin")))

    def test_tile_compression_uses_configured_workers(self):
        import time

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            release = root / "release-compression"
            args, builder = self.detail_args(root, release=release, release_after=10)
            self.write_helper(args, 16)
            real_compress = extract_full_terrain.compress_tile
            lock = threading.Lock()
            active = 0
            widest = 0

            def blocking_compress(tile):
                nonlocal active, widest
                with lock:
                    active += 1
                    widest = max(widest, active)
                try:
                    deadline = time.monotonic() + 10
                    while not release.exists():
                        if time.monotonic() > deadline:
                            raise AssertionError("Compression was never released")
                        time.sleep(0.01)
                    return real_compress(tile)
                finally:
                    with lock:
                        active -= 1

            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_builder(builder),
            ), patch(
                "extract_full_terrain.compress_tile", side_effect=blocking_compress
            ):
                report = extract(args)
            self.assertEqual(report["compression_tiles"], 16)
            self.assertEqual(widest, extract_full_terrain.COMPRESSION_WORKERS)
            self.assertFalse(list((args.output / "mesh3d/tiles").glob("*.bin")))

    def test_progress_prints_are_throttled_but_every_batch_is_counted(self):
        with tempfile.TemporaryDirectory() as folder:
            args = self.options(Path(folder))
            self.write_helper(args, 30)
            args.cave_rasterizer = None
            output = io.StringIO()
            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_scripts(args.depth_rasterizer),
            ), contextlib.redirect_stdout(output):
                report = extract(args)
            self.assertEqual(report["batches"], 30)
            self.assertEqual(report["triangles"], 240)
            progress = [
                record
                for record in map(json.loads, output.getvalue().splitlines())
                if record["stage"] == "full-terrain"
            ]
            self.assertLess(len(progress), 15)
            self.assertEqual(progress[0]["batch"], 1)
            self.assertEqual(progress[-1]["batch"], 30)
            self.assertEqual(progress[-1]["batches"], 30)
            self.assertEqual(progress[-1]["triangles"], 240)
            counts = [record["batch"] for record in progress]
            self.assertEqual(counts, sorted(set(counts)))

    def test_consumer_death_mid_pipeline_aborts_and_cleans_up(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            args = self.options(root)
            self.write_helper(args, 6)
            args.cave_rasterizer = None
            args.depth_rasterizer.write_text(
                "import json,sys\n"
                "for index,line in enumerate(sys.stdin):\n"
                " if index:\n"
                "  sys.exit(3)\n"
                " print(json.dumps({'consumed':line.strip()}),flush=True)\n"
            )
            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_scripts(args.depth_rasterizer),
            ):
                with self.assertRaisesRegex(
                    RuntimeError,
                    "Terrain helper failed|exited before|stopped accepting batches",
                ):
                    extract(args)
            self.assertEqual(list(args.work.iterdir()), [])
            self.assertFalse((args.output / "full-terrain-report.json").exists())

    def test_mesher_death_mid_pipeline_aborts_and_cleans_up(self):
        with tempfile.TemporaryDirectory() as folder:
            args = self.options(Path(folder))
            args.cave_rasterizer = None
            args.helper.write_text(
                "import json,pathlib,sys\n"
                "folder=pathlib.Path(sys.argv[2])\n"
                "for i in range(2):\n"
                " mesh=folder/f'batch-{i}.atlasmesh';mesh.write_bytes(b'test')\n"
                " print(json.dumps(dict(file=str(mesh),batch=i+1,batches=6,triangles=(i+1)*8)),flush=True)\n"
                " assert input()=='next'\n"
                "sys.exit(4)\n"
            )
            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_scripts(args.depth_rasterizer),
            ):
                with self.assertRaisesRegex(RuntimeError, "Terrain helper failed"):
                    extract(args)
            self.assertEqual(list(args.work.iterdir()), [])
            self.assertFalse((args.output / "full-terrain-report.json").exists())

    def test_cancellation_aborts_and_cleans_temporary_geometry(self):
        with tempfile.TemporaryDirectory() as folder:
            args = self.options(Path(folder))
            with patch(
                "extract_full_terrain.subprocess.Popen",
                side_effect=self.launch_scripts(
                    args.depth_rasterizer, args.cave_rasterizer
                ),
            ), patch("builtins.print", side_effect=KeyboardInterrupt):
                with self.assertRaises(KeyboardInterrupt):
                    extract(args)
            self.assertEqual(list(args.work.iterdir()), [])
            self.assertFalse((args.output / "full-terrain-report.json").exists())

    def test_wrong_acknowledgment_aborts_and_cleans_temporary_geometry(self):
        with tempfile.TemporaryDirectory() as folder:
            args = self.options(Path(folder), bad=True)
            real_popen = subprocess.Popen

            def launch(command, **options):
                if command[0] == str(args.depth_rasterizer):
                    command = [sys.executable, *command]
                return real_popen(command, **options)

            with patch("extract_full_terrain.subprocess.Popen", side_effect=launch):
                with self.assertRaisesRegex(RuntimeError, "acknowledge"):
                    extract(args)
            self.assertEqual(list(args.work.iterdir()), [])
            self.assertFalse((args.output / "full-terrain-report.json").exists())

    def test_multi_output_parser(self):
        args = extract_full_terrain.parser().parse_args([
            "--game", "game", "--helper", "helper.dll",
            "--metadata", "metadata.json", "--tags", "tags.tsv",
            "--output", "stage", "--work", "work",
            "--depth-rasterizer", "depth", "--cave-rasterizer", "cave",
            "--view-builder", "view", "--dotnet", "dotnet",
            "--grid-output", "full-4m:1024:C:/data/grids-4m",
            "--grid-output", "full-1m:4096:/data/grids-1m",
            "--mesh-output", "full-1m:1:/data/mesh-1m",
            "--mesh-output", "full-quarter:0.25:/data/mesh-quarter",
        ])
        grids, meshes = extract_full_terrain.parse_outputs(args)
        self.assertEqual(
            [(g["id"], g["resolution"]) for g in grids],
            [("full-4m", 1024), ("full-1m", 4096)],
        )
        self.assertEqual(grids[0]["path"], Path("C:/data/grids-4m"))
        self.assertEqual(
            [(m["id"], m["detail"]) for m in meshes],
            [("full-1m", 1.0), ("full-quarter", 0.25)],
        )
        args.grid_output = ["full-4m:1024:/a", "full-4m:2048:/b"]
        with self.assertRaisesRegex(ValueError, "Duplicate grid"):
            extract_full_terrain.parse_outputs(args)
        args.grid_output = ["full-4m:512:/a"]
        with self.assertRaisesRegex(ValueError, "Invalid grid resolution"):
            extract_full_terrain.parse_outputs(args)

    def test_multiple_consumers_share_one_mesher_stream(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            args = self.options(root)
            seen = root / "seen"
            seen.mkdir()
            consumer = root / "recording-consumer"
            consumer.write_text(
                "import json,pathlib,sys\n"
                "# argv: seen, '-', then depth/cave: tags,path,resolution\n"
                "# or view: mesh3d path,'8','--tiles',tiles,'--detail',d\n"
                "view = sys.argv[3].endswith('mesh3d')\n"
                "out=pathlib.Path(sys.argv[3] if view else sys.argv[4])\n"
                "for line in sys.stdin:\n"
                " file=line.rstrip('\\n')\n"
                " log=pathlib.Path(sys.argv[1])/(out.name+'-'+str(__import__('os').getpid())+'.txt')\n"
                " with open(log,'a') as handle:\n"
                "  handle.write(f'{out} {pathlib.Path(file).name}\\n')\n"
                " print(json.dumps({'consumed':file}),flush=True)\n"
                "out.mkdir(parents=True,exist_ok=True)\n"
                "(out/'index.json').write_text('{\"tiles\":[]}')\n"
            )
            # Consumer argv here is a recording variant: the first
            # argument after the script is the log path, injected by
            # wrapping each rasterizer/view-builder path below.
            wrapper = root / "wrapper.py"
            wrapper.write_text(
                "import subprocess,sys\n"
                f"raise SystemExit(subprocess.run([sys.executable, {str(consumer)!r}, {str(seen)!r}, *sys.argv[1:]]).returncode)\n"
            )
            for name in ("depth", "cave", "view"):
                script = root / name
                script.write_text(wrapper.read_text())
                script.chmod(0o755)
            args.depth_rasterizer = root / "depth"
            args.cave_rasterizer = root / "cave"
            args.view_builder = root / "view"
            args.grid_output = [
                f"full-4m:1024:{root / 'grids-4m'}",
                f"full-1m:4096:{root / 'grids-1m'}",
            ]
            args.mesh_output = [
                f"full-4m:4:{root / 'mesh-4m'}",
                f"full-1m:1:{root / 'mesh-1m'}",
            ]
            real_popen = subprocess.Popen

            def launch(command, **options):
                if Path(command[0]).name in ("depth", "cave", "view"):
                    command = [sys.executable, *command]
                return real_popen(command, **options)

            with patch(
                "extract_full_terrain.subprocess.Popen", side_effect=launch
            ):
                report = extract(args)
            self.assertEqual(report["batches"], 2)
            self.assertEqual(
                [g["id"] for g in report["grid_outputs"]],
                ["full-4m", "full-1m"],
            )
            self.assertEqual(
                [m["id"] for m in report["mesh_outputs"]],
                ["full-4m", "full-1m"],
            )
            lines = [
                line
                for log in sorted(seen.glob("*.txt"))
                for line in log.read_text().splitlines()
            ]
            # 2 batches x (2 grids x depth+cave + 2 view builders).
            self.assertEqual(len(lines), 12)
            for target in ("grids-4m", "grids-1m", "mesh-4m", "mesh-1m"):
                self.assertEqual(
                    sum(target in line for line in lines), 4
                    if target.startswith("grids") else 2,
                )

    @unittest.skipUnless(
        os.environ.get("ATLAS_TERRAIN_PROBE") and os.environ.get("ATLAS_TEST_GAME"),
        "Requires a locally published helper and installed game",
    )
    def test_original_game_mesher_produces_analytic_density_plane(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            metadata = root / "metadata.json"
            metadata.write_text('{"origin":[-2048,-3040,-2048]}')
            process = subprocess.run(
                [
                    os.environ.get("ATLAS_DOTNET", "dotnet"),
                    "--roll-forward",
                    "Major",
                    os.environ["ATLAS_TERRAIN_PROBE"],
                    os.environ["ATLAS_TEST_GAME"],
                    str(root),
                    str(metadata),
                    "--self-test",
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            report = json.loads(process.stdout)
            content = (root / "flat-plane.atlasmesh").read_bytes()
            self.assertEqual(content[:8], b"ATLASM01")
            self.assertEqual(
                struct.unpack_from("<Q", content, 8)[0], report["triangles"]
            )
            self.assertGreater(report["triangles"], 0)
            self.assertEqual(len(content), 16 + 48 * report["triangles"])
            for row in struct.iter_unpack("<12f", content[16:]):
                for height in (row[1], row[4], row[7]):
                    self.assertAlmostEqual(height, report["expected_world_y"], places=4)
                self.assertTrue(all(normal > 0.99 for normal in row[9:]))


if __name__ == "__main__":
    unittest.main()
