"""Analytic triangle test for the actual depth rasterizer; requires a C++17 compiler."""

from pathlib import Path
import os, shutil, tempfile, subprocess, struct, math, unittest

BASE = Path(__file__).resolve().parents[1]

COMPILER = next(
    (shutil.which(c) for c in ("clang++", "g++", "c++") if shutil.which(c)), None
)


def compile_raster(binary):
    if COMPILER is None:
        raise unittest.SkipTest("C++17 compiler unavailable")
    subprocess.run(
        [COMPILER, "-O2", "-std=c++17", str(BASE / "tools/raster_mesh_depth.cpp"), "-o", str(binary)],
        check=True,
    )


class MeshDepthTests(unittest.TestCase):
    def test_high_resolution_captures_a_subpixel_triangle(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            binary = root / ("raster.exe" if os.name == "nt" else "raster")
            compile_raster(binary)
            mesh = root / "Chunk-0-23-0.obj"
            mesh.write_text(
                "v 0 10 0\nv -0.3 10 0\nv 0 10 0.3\nvn 0 1 0\nf 1//1 2//1 3//1\n"
            )
            (root / "list").write_text(str(mesh) + "\n")
            (root / "tags").write_text("0 18 0 2\n")
            for width in [1024, 2048, 4096]:
                out = root / str(width)
                subprocess.run(
                    [
                        str(binary),
                        str(root / "list"),
                        str(root / "tags"),
                        str(out),
                        str(width),
                    ],
                    check=True,
                )
                self.assertEqual(
                    (out / "depth-surface.bin").stat().st_size, width * width * 4
                )
                with (out / "depth-surface.bin").open("rb") as stream:
                    value = struct.unpack("<f", stream.read(4))[0]
                if width == 4096:
                    self.assertEqual(value, -56)
                else:
                    self.assertTrue(math.isnan(value))
                # Each width writes six full depth planes (384 MiB at
                # 4096); keeping every width until the end needs about
                # half a gigabyte of temp space for no extra coverage.
                shutil.rmtree(out)
            result = subprocess.run(
                [
                    str(binary),
                    str(root / "list"),
                    str(root / "tags"),
                    str(root / "bad"),
                    "8192",
                ]
            )
            self.assertNotEqual(result.returncode, 0)

    def test_coordinate_flip_floor_and_ceiling(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            binary = root / ("raster.exe" if os.name == "nt" else "raster")
            compile_raster(binary)
            mesh = root / "Chunk-0-23-0.obj"
            # Game map mini coordinates become worldY = miniY*4 +23*128 -3040.
            # Upward floor at -56, downward ceiling at -16; OBJ X is reversed.
            mesh.write_text(
                "v 0 10 0\nv -8 10 0\nv 0 10 8\nv 0 20 0\nv -8 20 0\nv 0 20 8\nvn 0 1 0\nvn 0 -1 0\nf 1//1 2//1 3//1\nf 4//2 5//2 6//2\n"
            )
            (root / "list").write_text(str(mesh) + "\n")
            (root / "tags").write_text("0 18 0 2\n")
            subprocess.run(
                [
                    str(binary),
                    str(root / "list"),
                    str(root / "tags"),
                    str(root / "out"),
                ],
                check=True,
            )

            def pixel(name, x, z):
                data = (root / "out" / f"depth-{name}.bin").read_bytes()
                self.assertEqual(len(data), 1024 * 1024 * 4)
                return struct.unpack_from("<f", data, (z * 1024 + x) * 4)[0]

            self.assertEqual(pixel("surface", 1, 1), -16)
            self.assertEqual(pixel("jellyshroom", 1, 1), -56)
            self.assertTrue(math.isnan(pixel("islands", 1, 1)))
            self.assertTrue(math.isnan(pixel("surface", 9, 9)))
            self.assertTrue(math.isnan(pixel("ilz", 1, 1)))

    def test_batch_boundary_and_far_layer_tags(self):
        # Floors exactly on a 160m batch boundary and in batches far above and
        # below the dense layer table must still land in their tagged layer.
        # World Y = miniY * 4 - 96 for this chunk, so the floors are at
        # -2880 (batch y 1 exactly), 13060 (batch y 100) and -9440 (batch y -40).
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            binary = root / ("raster.exe" if os.name == "nt" else "raster")
            compile_raster(binary)
            mesh = root / "Chunk-0-23-0.obj"
            lines = []
            for mini_y in [-696, 3289, -2336]:
                lines += [
                    f"v 0 {mini_y} 0",
                    f"v -8 {mini_y} 0",
                    f"v 0 {mini_y} 8",
                ]
            lines.append("vn 0 1 0")
            lines += [
                "f " + " ".join(f"{i * 3 + j}//1" for j in [1, 2, 3])
                for i in range(3)
            ]
            mesh.write_text("\n".join(lines) + "\n")
            (root / "list").write_text(str(mesh) + "\n")
            (root / "tags").write_text("0 1 0 2\n0 100 0 3\n0 -40 0 4\n")
            subprocess.run(
                [str(binary), str(root / "list"), str(root / "tags"), str(root / "out")],
                check=True,
            )

            def pixel(name):
                data = (root / "out" / f"depth-{name}.bin").read_bytes()
                return struct.unpack_from("<f", data, (1024 + 1) * 4)[0]

            self.assertEqual(pixel("jellyshroom"), -2880)
            self.assertEqual(pixel("lost-river"), 13060)
            self.assertEqual(pixel("ilz"), -9440)
            self.assertEqual(pixel("surface"), 13060)


if __name__ == "__main__":
    unittest.main()
