"""3D caches preserve volumetric geometry and reject malformed source streams."""

import hashlib
import json
import os
from pathlib import Path
import queue
import shutil
import struct
import subprocess
import tempfile
import threading
import unittest


def _equivalence_triangles(shift):
    """Deterministic scene: shared vertices, flipped normals, cell-boundary,
    tiny, degenerate and far triangles (exact binary coordinates where the
    clustering boundary itself is under test)."""
    tris = []

    def height(i, j):
        return ((i * 5 + j * 11) % 13 - 6) * 1.25

    for i in range(16):
        for j in range(12):
            x0, x1 = -32 + i * 4 + shift, -28 + i * 4 + shift
            z0, z1 = -24 + j * 3.5, -20.5 + j * 3.5
            a = (x0, height(i, j), z0)
            b = (x1, height(i + 1, j), z0)
            c = (x0, height(i, j + 1), z1)
            d = (x1, height(i + 1, j + 1), z1)
            ny = -1.0 if (i + j) % 3 == 0 else 1.0
            tris.append((*a, *b, *c, 0.0, ny, 0.0))
            tris.append((*b, *d, *c, 0.0, ny, 0.0))
    tris += [
        (-8, 0, -8, 0, 0, -8, -8, 0, 0, 0, 1, 0),
        (0.1, 0.2, 0.3, 0.35, 0.2, 0.3, 0.1, 0.2, 0.55, 0, -1, 0),
        (1, 1, 1, 2, 2, 2, 3, 3, 3, 0, 1, 0),  # degenerate
        (4, 4, 4, 4, 4, 4, 9, 4, 4, 0, 1, 0),  # degenerate
        (500.5, -99.75, -500.25, 516.5, -99.75, -500.25, 500.5, -83.75, -484.25, 1, 1, 1),
        (-0.25, -0.5, -0.75, 0.25, -0.5, -0.75, -0.25, 0.5, 0.25, 0, 0, 0),
        (10.3, 20, 10, 10.6, 20, 10, 10.3, 20, 10.6, 0, 1, 0),
        (-10.6, 21, -10, -10.3, 21, -10, -10.6, 21, -9.4, 0, 1, 0),
        (10.32, 22, 12, 10.34, 22, 12, 10.32, 22, 12.4, 0, 1, 0),
    ]
    return tris


# SHA-256 of every output file for _equivalence_triangles, captured from the
# builder before the bulk-write/shared-normal/cache optimisation. Any change
# to vertex ids, ordering, sums, winding or serialisation breaks these.
_EQUIVALENCE_GOLDEN = {'8/1': {'index.json': '183a71575c778c0520dfdd8c9e9551e1adfb7eb5a2790b5898f209a6a5565ebf',
         'terrain.bin': 'f2079cec53531563b351f0ffa4f242cb5f9991e7218df686539a99b28b59f7be',
         'tiles/a.bin': '2dcc1c8025521fad9c96500b7eff9c4c7a56e1bb21267600d97b8b66b29f994e',
         'tiles/b.bin': '0e3ccd3f1b9f58d8508913011d56f6ed8a296d7fe579d21b2d3666081f1c110a'},
 '8/0.5': {'index.json': '8400c6a754b516195c8d2e78412666536cba7d892a3043b6259cd28fdbe050cb',
           'terrain.bin': 'f2079cec53531563b351f0ffa4f242cb5f9991e7218df686539a99b28b59f7be',
           'tiles/a.bin': 'a5126ff4fed620582aafc96f12bf748039e3f0996e37497f00b2664c00ab5122',
           'tiles/b.bin': '4e9e3cd0c7fa47d61f5d8c62ef99246f3c4af8fbaa0f74e611ffc65b7ac711f7'},
 '8/0.25': {'index.json': 'b0db42c6ed6727c0dbd311a11a1dd940038a89b27ff8bff570f9472a38bb841e',
            'terrain.bin': 'f2079cec53531563b351f0ffa4f242cb5f9991e7218df686539a99b28b59f7be',
            'tiles/a.bin': '6203db11c586613778054fd034fa864806286fed57354cfd9a027052d8a21286',
            'tiles/b.bin': 'd3eb9c692f659a81e455ae9e5830e3bfb6441ba8356d81e9c0f46dcb1cd310fe'},
 '3/0.3333333333333333': {'index.json': 'e0c192218673d4ebb5e11d4672ecee6289b97f9ff19ab327b1cbde2f07079c2e',
                          'terrain.bin': 'c28b18072e4492cad9d6c1774b5efb594675b1fd01c62db22cfb3132bf54ce68',
                          'tiles/a.bin': 'c6fd38b4fedf068f09b0d9dfce9844dad1fbc0d22fdf68e5c6043c9818e02eb4',
                          'tiles/b.bin': '4bf2ac9f8b137ff6b6281d5af4b4488116d75bb2157252ae45b937091b7382db'},
 '8/None': {'index.json': '92297b67140c4cdd003a61d0b6e917059a71e4e91f0abe5229110f994d9538a1',
            'terrain.bin': 'f2079cec53531563b351f0ffa4f242cb5f9991e7218df686539a99b28b59f7be'}}


class ViewMeshTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        compiler = shutil.which("clang++") or shutil.which("g++")
        if not compiler:
            raise unittest.SkipTest("C++ compiler required")
        cls.tmp = tempfile.TemporaryDirectory()
        cls.binary = Path(cls.tmp.name) / (
            "builder.exe" if os.name == "nt" else "builder"
        )
        subprocess.run(
            [
                compiler,
                "-O2",
                "-std=c++17",
                *([] if os.name == "nt" else ["-pthread"]),
                str(Path(__file__).with_name("build_view_mesh.cpp")),
                "-o",
                str(cls.binary),
            ],
            check=True,
        )

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def test_floor_and_roof_remain_separate_in_indexed_3d_mesh(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            mesh = root / "source.atlasmesh"
            triangles = [
                struct.pack("<12f", 0, y, 0, 32, y, 0, 0, y, 32, n, n, n)
                for y, n in [(-56, 1), (-16, -1)]
            ]
            mesh.write_bytes(b"ATLASM01" + struct.pack("<Q", 2) + b"".join(triangles))
            (root / "list").write_text(str(mesh) + "\n")
            subprocess.run(
                [str(self.binary), str(root / "list"), str(root / "out"), "4"],
                check=True,
            )
            data = (root / "out/terrain.bin").read_bytes()
            nv, ni = struct.unpack_from("<II", data, 8)
            self.assertEqual(data[:8], b"ATLAS3D1")
            self.assertEqual(ni, 6)
            self.assertEqual(len(data), 40 + nv * 24 + ni * 4)
            vertices = list(struct.iter_unpack("<6f", data[40 : 40 + nv * 24]))
            self.assertEqual({v[1] for v in vertices}, {-56, -16})
            indices = struct.unpack("<" + "I" * ni, data[40 + nv * 24 :])
            self.assertTrue(all(i < nv for i in indices))
            self.assertEqual(
                json.loads((root / "out/index.json").read_text())["source_triangles"], 2
            )

    def test_duplicate_faces_are_removed_across_source_chunks(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            payload = (
                b"ATLASM01"
                + struct.pack("<Q", 1)
                + struct.pack("<12f", 0, -20, 0, 32, -20, 0, 0, -20, 32, 1, 1, 1)
            )
            for name in ["a.atlasmesh", "b.atlasmesh"]:
                (root / name).write_bytes(payload)
            (root / "list").write_text(
                str(root / "a.atlasmesh") + "\n" + str(root / "b.atlasmesh") + "\n"
            )
            subprocess.run(
                [str(self.binary), str(root / "list"), str(root / "out"), "4"],
                check=True,
            )
            data = (root / "out/terrain.bin").read_bytes()
            self.assertEqual(struct.unpack_from("<I", data, 12)[0], 3)

    def test_bad_stream_does_not_publish_a_mesh(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            mesh = root / "source.atlasmesh"
            mesh.write_bytes(b"ATLASM01" + struct.pack("<Q", 1))
            (root / "list").write_text(str(mesh) + "\n")
            result = subprocess.run(
                [str(self.binary), str(root / "list"), str(root / "out")],
                capture_output=True,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse((root / "out/terrain.bin").exists())

    def test_mini2_mesh_uses_world_units(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            mesh = root / "Chunk-16-23-16.obj"
            mesh.write_text("v 0 0 0\nv -8 0 0\nv 0 0 8\nf 1 2 3\n")
            (root / "list").write_text(str(mesh) + "\n")
            subprocess.run(
                [str(self.binary), str(root / "list"), str(root / "out"), "4"],
                check=True,
            )
            data = (root / "out/terrain.bin").read_bytes()
            bounds = struct.unpack_from("<6f", data, 16)
            self.assertEqual(bounds, (0, -96, 0, 32, -96, 32))

    def test_detail_tiles_preserve_overview_and_fractional_source_geometry(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            mesh = root / "source.atlasmesh"
            faces = [(0, 0, 0, 0.4, 0, 0, 0, 0, 0.4), (0, 2, 0, 16, 2, 0, 0, 2, 16)]
            mesh.write_bytes(
                b"ATLASM01"
                + struct.pack("<Q", len(faces))
                + b"".join(struct.pack("<12f", *face, 1, 1, 1) for face in faces)
            )
            (root / "list").write_text(str(mesh) + "\n")
            subprocess.run(
                [str(self.binary), str(root / "list"), str(root / "overview"), "8"],
                check=True,
            )
            for detail in (4, 2, 1, 0.5, 1 / 3, 0.25):
                out = root / str(detail)
                subprocess.run(
                    [
                        str(self.binary),
                        str(root / "list"),
                        str(out),
                        "8",
                        "--tiles",
                        str(out / "tiles"),
                        "--detail",
                        str(detail),
                    ],
                    check=True,
                )
                self.assertEqual(
                    (out / "terrain.bin").read_bytes(),
                    (root / "overview/terrain.bin").read_bytes(),
                )
                index = json.loads((out / "index.json").read_text())
                tile = index["tiles"][0]
                self.assertAlmostEqual(index["detail_metres"], detail, places=5)
                self.assertEqual(tile["key"], "source")
                self.assertEqual(tile["file"], "tiles/source.bin")
                payload = (out / tile["file"]).read_bytes()
                nv, ni = struct.unpack_from("<II", payload, 8)
                self.assertEqual(len(payload), 40 + 24 * nv + 4 * ni)
                self.assertEqual(tile["vertices"], nv)
                self.assertEqual(tile["indices"], ni)
                if detail <= 1 / 3:
                    self.assertEqual(tile["triangles"], 2)
                if detail >= 0.5:
                    self.assertEqual(tile["triangles"], 1)
                self.assertLessEqual(nv, 6)

    def test_output_is_byte_identical_to_golden(self):
        # Covers power-of-two cells (8/1/0.5/0.25), a non-power-of-two
        # overview and detail (3, 1/3), tiles on/off, duplicates across
        # chunks, flipped and degenerate triangles.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            first = _equivalence_triangles(0)
            second = first[:50] + _equivalence_triangles(2)
            for name, tris in [("a.atlasmesh", first), ("b.atlasmesh", second)]:
                (root / name).write_bytes(
                    b"ATLASM01"
                    + struct.pack("<Q", len(tris))
                    + b"".join(struct.pack("<12f", *t) for t in tris)
                )
            (root / "list").write_text(
                str(root / "a.atlasmesh") + "\n" + str(root / "b.atlasmesh") + "\n"
            )
            configs = [
                ("8", "1"),
                ("8", "0.5"),
                ("8", "0.25"),
                ("3", "0.3333333333333333"),
                ("8", None),
            ]
            for cell, detail in configs:
                # The tiled 1m config also runs serially and with tile
                # workers; every thread count must hit the same golden.
                thread_counts = [None, "0", "3"] if detail == "1" else [None]
                for threads in thread_counts:
                    out = root / f"out-{cell}-{detail}-{threads}"
                    args = [str(self.binary), str(root / "list"), str(out), cell]
                    if detail is not None:
                        args += ["--tiles", str(out / "tiles"), "--detail", detail]
                    if threads is not None:
                        args += ["--threads", threads]
                    subprocess.run(args, check=True)
                    digests = {
                        path.relative_to(out).as_posix(): hashlib.sha256(
                            path.read_bytes()
                        ).hexdigest()
                        for path in sorted(p for p in out.rglob("*") if p.is_file())
                    }
                    self.assertEqual(
                        digests, _EQUIVALENCE_GOLDEN[f"{cell}/{detail}"]
                    )


    def _write_batches(self, root, count):
        paths = []
        for index in range(count):
            tris = _equivalence_triangles(index)
            path = root / f"batch{index}.atlasmesh"
            path.write_bytes(
                b"ATLASM01"
                + struct.pack("<Q", len(tris))
                + b"".join(struct.pack("<12f", *t) for t in tris)
            )
            paths.append(path)
        return paths

    def test_tile_workers_match_serial_and_acknowledge_in_order(self):
        # Streaming mode: each acknowledgement must arrive in batch order
        # and only once that batch's tile file is complete, because the
        # coordinator compresses the tile and unlinks the batch on ack.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            paths = self._write_batches(root, 12)
            serial = root / "serial"
            (root / "list").write_text(
                "\n".join(str(p) for p in paths) + "\n"
            )
            subprocess.run(
                [
                    str(self.binary),
                    str(root / "list"),
                    str(serial),
                    "8",
                    "--tiles",
                    str(serial / "tiles"),
                    "--detail",
                    "1",
                    "--threads",
                    "0",
                ],
                check=True,
            )
            streamed = root / "streamed"
            process = subprocess.Popen(
                [
                    str(self.binary),
                    "-",
                    str(streamed),
                    "8",
                    "--tiles",
                    str(streamed / "tiles"),
                    "--detail",
                    "1",
                    "--threads",
                    "3",
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
            )
            acknowledged = []
            for path in paths:
                process.stdin.write(str(path) + "\n")
                process.stdin.flush()
            process.stdin.close()
            for line in process.stdout:
                record = json.loads(line)
                acknowledged.append(record["consumed"])
                tile = streamed / "tiles" / (Path(record["consumed"]).stem + ".bin")
                self.assertTrue(tile.is_file(), "ack before tile was written")
            process.stdout.close()
            self.assertEqual(process.wait(), 0)
            self.assertEqual(acknowledged, [str(p) for p in paths])
            for path in sorted(p for p in serial.rglob("*") if p.is_file()):
                relative = path.relative_to(serial)
                self.assertEqual(
                    hashlib.sha256(path.read_bytes()).hexdigest(),
                    hashlib.sha256((streamed / relative).read_bytes()).hexdigest(),
                    str(relative),
                )

    def test_streaming_acknowledgements_do_not_wait_for_next_batch(self):
        # Regression: acknowledgements were only emitted when the main
        # thread submitted or collected a job, so once it blocked waiting
        # for the next input line, finished tiles were never acknowledged
        # and the coordinator deadlocked (the final batches of a real
        # import stalled indefinitely). Every ack must arrive while stdin
        # is still open and no further batch is sent.
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            paths = []
            for index in range(12):
                # Repeat the scene so tile builds lag the overview reads
                # and jobs are still pending when the input runs dry.
                tris = _equivalence_triangles(index) * 200
                path = root / f"batch{index}.atlasmesh"
                path.write_bytes(
                    b"ATLASM01"
                    + struct.pack("<Q", len(tris))
                    + b"".join(struct.pack("<12f", *t) for t in tris)
                )
                paths.append(path)
            out = root / "streamed"
            process = subprocess.Popen(
                [
                    str(self.binary),
                    "-",
                    str(out),
                    "8",
                    "--tiles",
                    str(out / "tiles"),
                    "--detail",
                    "1",
                    "--threads",
                    "3",
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
            )
            lines = queue.Queue()

            def drain():
                for line in process.stdout:
                    lines.put(line)
                lines.put(None)

            threading.Thread(target=drain, daemon=True).start()
            try:
                for path in paths:
                    process.stdin.write(str(path) + "\n")
                process.stdin.flush()
                acknowledged = []
                while len(acknowledged) < len(paths):
                    try:
                        line = lines.get(timeout=20)
                    except queue.Empty:
                        self.fail(
                            "acknowledgements stalled at "
                            f"{len(acknowledged)}/{len(paths)} with stdin open"
                        )
                    self.assertIsNotNone(line, "builder exited early")
                    acknowledged.append(json.loads(line)["consumed"])
                self.assertEqual(acknowledged, [str(p) for p in paths])
            finally:
                if process.stdin and not process.stdin.closed:
                    process.stdin.close()
            self.assertEqual(process.wait(timeout=20), 0)
            process.stdout.close()
            index = json.loads((out / "index.json").read_text())
            self.assertEqual(len(index["tiles"]), len(paths))

    def test_tile_workers_reject_duplicate_tile_key(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            paths = []
            for folder_name in ("a", "b"):
                (root / folder_name).mkdir()
                path = root / folder_name / "same.atlasmesh"
                tris = _equivalence_triangles(0)
                path.write_bytes(
                    b"ATLASM01"
                    + struct.pack("<Q", len(tris))
                    + b"".join(struct.pack("<12f", *t) for t in tris)
                )
                paths.append(path)
            (root / "list").write_text("\n".join(str(p) for p in paths) + "\n")
            result = subprocess.run(
                [
                    str(self.binary),
                    str(root / "list"),
                    str(root / "out"),
                    "8",
                    "--tiles",
                    str(root / "out/tiles"),
                    "--detail",
                    "1",
                    "--threads",
                    "3",
                ],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Duplicate tile key: same", result.stderr)
            self.assertFalse((root / "out/terrain.bin").exists())
            self.assertFalse((root / "out/index.json").exists())

    def test_invalid_thread_count_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            result = subprocess.run(
                [str(self.binary), str(root / "list"), str(root / "out"), "8",
                 "--threads", "99"],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(result.returncode, 0)


if __name__ == "__main__":
    unittest.main()
