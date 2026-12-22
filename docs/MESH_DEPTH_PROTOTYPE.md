# Mesh-depth prototype (debug only)

Prototype branch work, not a shipped feature. It answers one question:
does rendering surface depth straight from imported Full Mesh geometry
at 4096/8192/12288/16384 mirror the reference depth map better than
the 4096 height grid plus the Reference preset?

## Run it

```sh
cd ~/Desktop/atlas
cargo build-fast
./target/fast/atlas --mesh-depth-prototype \
  ~/Desktop/atlas-data/<game>/data/map-imports/full-1m \
  ~/Desktop/mesh-depth-out \
  --resolution 8192 --memory-mb 1024 --preset reference
```

Find the profile root if the layout differs:

```sh
find ~/Desktop/atlas-data -type d -path '*map-imports/full-*' -maxdepth 6
```

Outputs in the chosen output folder, never the repo: mesh-depth PNG,
height-grid comparison PNG at native grid resolution, optional
`--crop x,z,size_m` crop, `mesh-depth-metrics.json`, and a
`mesh-depth-cache` folder with triangle bins and the quantised height
sidecar. Synthetic benchmark: `--mesh-depth-prototype --benchmark`.

## Semantics and exclusions

Surface only, topmost hit per x/z column. Cave layers, authored
objects, the Aurora model and the Floating Island model are excluded.
Whatever the terrain mesh itself contains is included, so island
geometry already baked into the terrain mesh would appear; the
reference Aurora outline will not, because that is object rendering.
Void biome cells are masked to background using the biome grid.
No-hit columns are background, never invented height.

## Memory budget

`--memory-mb` accepts 128 to 4096 and is the prototype form of the
proposed Debug slider (128 MB to 4 GB, plus Auto). It controls:

- Strip height: taller strips mean fewer bin files, less halo
  re-rasterisation and better cache locality.
- Worker count: 1 per 256 MB, capped at 8 and at core count. Each
  worker owns a row band of the current strip.
- Whether shaded strips stay in memory or are re-read from the
  quantised sidecar.

Pipeline: stream-decode each mesh tile once and bin triangles by
strip into cache files (bounded writers, at most 64 strips), then
rasterise strip by strip with halo rows for relief sampling, write
the sidecar, then shade into a streaming PNG. No full f32 raster is
held at high resolution unless the budget is at least twice the
raster size. Mesh decode holds one tile's vertices only (12 bytes
each), never normals or the full index buffer.

Quality-preserving choices: topmost-hit rasterisation is exact at
pixel centres; sidecar heights are i32 millimetres, maximum error
0.5 mm, labelled in metrics. Nothing is downsampled, smoothed or
approximated to fit the budget; a smaller budget only changes strip
size, worker count and re-read behaviour.

## Where extra memory helps, plateaus, or hurts

- Helps: more workers until cores saturate; taller strips until halo
  overhead and bin re-reads are negligible; keeping strips in memory
  avoids sidecar re-read and dequantisation in the shade phase.
- Plateaus: once workers equal cores and strips are tall enough that
  halo rows are a small fraction, rasterisation is CPU-bound on
  covered pixels times overlap layers. Extra budget buys nothing.
- Hurts: very tall strips at 16384 push the working set past cache,
  so per-pixel topmost comparisons thrash; more workers than cores
  only adds contention. Bin cache on slow storage can dominate at
  small budgets because every triangle record is written and re-read;
  that is IO-bound, not raster-bound, and the metrics separate bin,
  rasterise and shade seconds so the phases are distinguishable.
- Repeated mesh decode is avoided by binning once. The cost moved
  to bin write/read volume, reported as `bin_cache_bytes`.

Benchmark numbers from `--benchmark` are synthetic (procedural ridge
mesh, no import IO) and only compare strip/worker behaviour. Real
timings must come from Maddy's Mac run and its metrics file.

## Import-option design assessment

- Sidecar format: per-strip zlib of i32 millimetre heights with a
  no-hit sentinel; all-void strips are empty files (sparse void).
  Raw size is 4 bytes per pixel (64 MB at 4096, 256 MB at 8192,
  1 GB at 16384) before compression; compressed size is measured in
  metrics. Delta or predictor coding per row would compress further
  and is the obvious next step if storage matters.
- Cache invalidation: key the sidecar by mesh tile signatures, cell
  size, resolution and prototype version; regenerate when any tile
  changes. DepthParams do not invalidate heights, only shading.
- Cave layers: each extra layer multiplies sidecar storage and
  raster time, and topmost semantics are wrong for caves (ceilings
  versus floors need interval data Atlas already stores separately).
  Surface-only is the right first scope.
- Web serving: serve shaded PNGs downsampled to 1024/2048/4096 from
  the sidecar, cache-keyed by parameter version like current layers.
  Never ship the raw sidecar to the browser.
- Runtime GPU render alternative: orthographic mesh render with a
  depth/normal shader would make slider changes near-instant on
  desktop and export, and Atlas already has the mesh on GPU. It does
  not help web (no GPU in the local server path), complicates exact
  topmost-height semantics for relief sampling, and still needs a
  raster readback for contour/edge terms. Recommendation: import
  sidecar for shared desktop/web/export truth, GPU only if live
  slider latency on desktop proves unacceptable.

## Limits

Exact visual match to the reference is unproven until run against a
real Full Mesh import and compared crop by crop. Source triangle
detail caps useful resolution; beyond it, higher resolution only
smooths triangle edges. Pixel-centre sampling can alias thin
features at 4096 that supersampling would catch, at linear cost.
