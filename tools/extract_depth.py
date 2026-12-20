"""Extract depth rasters from the game's actual WorldMeshes/Mini2 triangle meshes.

Usage: python3 tools/extract_depth.py /path/to/Subnautica --assetstudio /path/to/AssetStudioModCLI.dll
Requires dotnet (AssetStudio runtime), clang++ and Python3. No network is used.
Use --meshes /existing/obj/folder to reuse a previous AssetStudio export.
"""

from pathlib import Path
from game_layout import game_root, bundle_dir, find_bundle, dotnet
from game_world import origin as world_origin
import argparse, subprocess, os, json, hashlib, struct, math
from fs_utils import ensure_dir

p = argparse.ArgumentParser()
p.add_argument("game", type=Path)
p.add_argument("--assetstudio", type=Path)
p.add_argument("--meshes", type=Path)
p.add_argument("--work", type=Path, default=Path("work/depth-extraction"))
a = p.parse_args()
base = Path(__file__).resolve().parents[1]
ensure_dir(a.work, parents=True, exist_ok=True)
bundle = find_bundle(a.game, "main-discrete_assets_worldmeshes_")
meshdir = a.meshes or a.work / "meshes"
if not a.meshes:
    if not a.assetstudio:
        p.error("--assetstudio required unless --meshes supplied")
    env = dict(os.environ, DOTNET_ROLL_FORWARD="Major")
    subprocess.run(
        [dotnet(), str(a.assetstudio), str(bundle), "-t", "mesh", "-o", str(meshdir)],
        env=env,
        check=True,
    )
meshes = sorted(meshdir.rglob("Chunk-*.obj"))
if not (meshes):
    raise ValueError("No terrain OBJ meshes")
manifest = a.work / "mesh-list.txt"
manifest.write_text(
    "\n".join(str(p.resolve()) for p in meshes) + "\n", encoding="utf-8"
)
# The parent atlas extractor supplies game-defined BatchRoot biome overrides.
records = json.loads((base / "data/cave-batches.json").read_text(encoding="utf-8-sig"))
names = ["islands", "surface", "jellyshroom", "lost-river", "ilz", "lava-lakes"]
tags = a.work / "cave-batches.tsv"
with tags.open("w", encoding="utf-8") as f:
    for r in records:
        if r.get("layer") in names:
            f.write(" ".join(map(str, [*r["batch"], names.index(r["layer"])])) + "\n")
binary = (a.work / "raster_mesh_depth").resolve()
subprocess.run(
    [
        "clang++",
        "-O3",
        "-std=c++17",
        str(base / "tools/raster_mesh_depth.cpp"),
        "-o",
        str(binary),
    ],
    check=True,
)
subprocess.run([str(binary), str(manifest), str(tags), str(base / "data")], check=True)
print("Depth maps written to", base / "data")
report = json.loads(
    (base / "data/terrain-raster-stats.json").read_text(encoding="utf-8-sig")
)
# Document raster orientation and missing-value semantics alongside the binary files consumed by Rust.
report.update(
    width=1024,
    height=1024,
    format="float32 little endian, row0 minimum Z",
    pixel_metres=4,
    world_origin_xz=[world_origin(a.game)[0], world_origin(a.game)[2]],
    unknown="NaN",
    layers={},
)
for name in names:
    file = base / f"data/depth-{name}.bin"
    data = file.read_bytes()
    values = [x[0] for x in struct.iter_unpack("<f", data) if math.isfinite(x[0])]
    report["layers"][name] = dict(
        valid_pixels=len(values),
        min_y=min(values) if values else None,
        max_y=max(values) if values else None,
        sha256=hashlib.sha256(data).hexdigest(),
    )
report["method"] = (
    "Actual WorldMeshes/Mini2 OBJ triangle rasterization at 4m pixel centers. Undo AssetStudio X negation; (chunk*32 + local)*4 plus world origin. Surface highest triangle hit; islands highest hit with Y>=0; cave layers highest upward-facing hit within batches whose game overrideBiome belongs to layer."
)
report["limits"] = [
    "Mini2 is the game scanner map mesh at quarter resolution, not the full-resolution runtime terrain mesh.",
    "Cave floors are topmost upward-facing surfaces per tagged game batch and pixel; stacked floors within one cave layer are collapsed.",
    "Game batch biome tags are 160m cubes, not exact AtmosphereVolume collider contours.",
    "Holes or absent exported geometry remain NaN; no inferred terrain fill.",
    "Meshes for separate prefab structures and interiors are not included in these WorldMeshes terrain rasters.",
]
report["source_bundle_sha256"] = hashlib.sha256(bundle.read_bytes()).hexdigest()
(base / "data/depth-report.json").write_text(
    json.dumps(report, indent=2) + "\n", encoding="utf-8"
)
print(json.dumps(report, indent=2))
