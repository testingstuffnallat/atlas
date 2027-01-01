# Mesh-depth prototype CLI

The in-app feature is documented in `docs/MESH_DEPTH.md`. This CLI remains for offline comparison and metrics. It answers one question: does rendering surface depth straight from imported Full Terrain geometry at 4096/8192/12288/16384 mirror the reference depth map better than the height grid plus a depth preset? The default preset is Desktop Classic; `--preset reference` remains available.

## Run it

```sh
cd ~/Desktop/atlas
cargo build-fast
./target/fast/atlas --mesh-depth-prototype \
  ~/Desktop/atlas-data/data/map-imports/full-1m \
  ~/Desktop/mesh-depth-out \
  --resolution 8192 --memory-mb 1024 --preset desktop-new
```

The profile root is the folder containing `metadata.json`,
`depth-surface.bin` and `mesh3d/`; adjust the path if the data
directory layout differs. Send back `mesh-depth-metrics.json` from the output folder with any screenshot: it now records the relief range used, sampled height percentiles, and how many pixels were filled from the height grid.

Preset names match the depth preset labels, with hyphens accepted in place of spaces, so `--preset desktop-classic` selects Desktop Classic. The former `--preset desktop-default` spelling remains a compatibility alias for that same preset.

Outputs in the chosen output folder, never the repo: mesh-depth PNG, height-grid comparison PNG at native grid resolution, optional
`--crop x,z,size_m` crop, `mesh-depth-metrics.json`, and a
`mesh-depth-cache` folder with triangle bins and the quantised height
sidecar. Synthetic benchmark: `--mesh-depth-prototype --benchmark`.

## Semantics and exclusions

Topmost hit per x/z column from the imported detail tiles. Those tiles are a vertex-clustered viewing mesh and contain underground geometry, so "surface only" is not a property of the mesh: opaque topmost selection occludes cave layers wherever surface triangles exist, and the first real run ghosted Lost River through surface holes (a scanline half-pixel error dropped left-edge pixel centres, since fixed, plus clustering holes). As a safety net, a hit far outside the imported surface height grid's local band (6 m margin) is filled from the grid and counted in metrics as
`filled_below_pixels` / `filled_above_pixels`; a large filled
fraction after the scanline fix would mean missing or holed detail tiles, not a shading problem. Floating islands survive because the grid surface is itself topmost. The Aurora outline will not appear, because that is object rendering. Finite void biome terrain is preserved and shaded; Trim Map Edge is an opt-in display mask and is not baked in. Earlier prototype runs masked void cells to background, so their sidecars are stale by format semantics. No-hit columns inside the world are filled from the height grid and counted.

Detail-tile boundary vertices are welded before rasterisation, using the same deterministic neighbour logic as the 3D viewer: chunks are simplified independently, so a shared clustering cell can have different centroids on opposite sides of a source-batch boundary, and rasterising the raw tiles cracked the surface along those cuts (the faint regular 160 m grid lines in the second real run, which the height-grid comparison did not show). Metrics record `seam_welded_vertices` and `seam_welded_tiles` so a rerun proves welding engaged. Neighbour reads are position-only and stop after the vertex records, so welding does not repeat viewer face dedupe or signature work.

Shading uses edge-aware smoothed heights (about 1 m radius, height weight falling off over 4 m) so clustered-facet grain does not amplify through relief, contour and edge terms, while island rims and cliffs stay sharp. The sidecar keeps unsmoothed selected heights. Mesh and height-grid comparison shade through the same relief range, taken from the height grid, so tone differences reflect geometry rather than percentile sampling.

## Memory budget

`--memory-mb` accepts 128 to 4096, matching the in-app Mesh Depth
Memory slider (128 MB to 4 GB). There is no Auto setting. It controls:

- Strip height: taller strips mean fewer bin files, less halo re-rasterisation and better cache locality.
- Worker count: 1 per 256 MB, capped at 8 and at core count. Each worker owns a row band of the current strip.
- Whether shaded strips stay in memory or are re-read from the quantised sidecar.

Pipeline: stream-decode each mesh tile once and bin triangles by strip into cache files (bounded writers, at most 64 strips), then rasterise strip by strip with halo rows for relief sampling, write the sidecar, then shade into a streaming PNG. No full f32 raster is held at high resolution unless the budget is at least twice the raster size. Mesh decode holds one tile's vertices only (12 bytes each), never normals or the full index buffer.

Quality-preserving choices: topmost-hit rasterisation is exact at pixel centres; sidecar heights are i32 millimetres, maximum error 0.5 mm, labelled in metrics. Nothing is downsampled or approximated to fit the budget; a smaller budget only changes strip size, worker count and re-read behaviour. The edge-aware smoothing above is a shading choice at every budget, not a budget tradeoff.

## Where extra memory helps, plateaus, or hurts

- Helps: more workers until cores saturate; taller strips until halo overhead and bin re-reads are negligible; keeping strips in memory avoids sidecar re-read and dequantisation in the shade phase.
- Plateaus: once workers equal cores and strips are tall enough that halo rows are a small fraction, rasterisation is CPU-bound on covered pixels times overlap layers. Extra budget buys nothing.
- Hurts: very tall strips at 16384 push the working set past cache, so per-pixel topmost comparisons thrash; more workers than cores only adds contention. Bin cache on slow storage can dominate at small budgets because every triangle record is written and re-read; that is IO-bound, not raster-bound, and the metrics separate bin, rasterise and shade seconds so the phases are distinguishable.
- Repeated mesh decode is avoided by binning once. The cost moved to bin write/read volume, reported as `bin_cache_bytes`.

Benchmark numbers from `--benchmark` are synthetic (procedural ridge mesh, no import IO) and only compare strip/worker behaviour. Real timings must come from Maddy's Mac run and its metrics file.

## Import sidecar design

- Sidecar format: per-strip zlib of i32 millimetre heights with a no-hit sentinel; all-void strips are empty files (sparse void). Raw size is 4 bytes per pixel (64 MB at 4096, 256 MB at 8192, 1 GB at 16384) before compression; compressed size is measured in metrics. Delta or predictor coding per row would compress further and is the obvious next step if storage matters.
- Cache invalidation: key the sidecar by mesh tile signatures, cell size, resolution and prototype version; regenerate when any tile changes. DepthParams do not invalidate heights, only shading.
- Cave layers: each extra layer multiplies sidecar storage and raster time, and topmost semantics are wrong for caves (ceilings versus floors need interval data Atlas already stores separately). Surface-only is the right first scope.
- Web serving: serve shaded PNGs downsampled to 1024/2048/4096 from the sidecar, cache-keyed by parameter version like current layers. Never ship the raw sidecar to the browser.
- Runtime GPU render alternative: now implemented as the Mesh Depth GPU prototype (Settings, Unfinished, under Mesh Depth; see `docs/MESH_DEPTH.md`). It renders the desktop 2D viewport mesh top-down into a height target with the same surface-band selection, fills from the surface grid, smooths and shades in fullscreen passes, and falls back to the sidecar then the height grid. It does not help web (no GPU in the local server path) and does not change export, which still uses the sidecar for shared desktop/web/export truth. Its known parity limits (viewport-resolution aliasing, LOD coverage seams, per-fragment band test, zoom-dependent smoothing radius, viewport-edge relief clamping) are listed in `docs/MESH_DEPTH.md` and need visual A/B against the sidecar before any decision to prefer it.

## Limits

Exact visual match to the reference is unproven until the fixed prototype is rerun against the real Full Terrain import and compared crop by crop; the first real run (8192, Reference) was dark, grainy and ghosted for the reasons above, with mesh mean absolute gradient 62.7 against the height grid's 2.8. The second run fixed ghosting and grain (gradient 1.6 against the grid's 2.6, filled fraction
0.36%) but kept faint batch-boundary lines and a black halo around
the Underwater Islands. The third run, with boundary welding and discontinuity-aware shading, removed the tile lines and halo: 1,846,023 vertices welded across 2,322 of 2,325 tiles, filled fraction down to 0.0044%, mesh gradient 0.59 against the grid's
1.15. It also took 79.8 s against 34.7 s before, almost all of it
in bin decode: the 64-entry boundary cache thrashed against a neighbour working set of several hundred tiles, decoding neighbour vertex streams repeatedly. The position cache is now sized from the memory budget (up to 1,024 entries) and tiles are processed in coordinate order for locality; metrics report boundary loads and hits so the next rerun can prove the repeated decode is gone. The island close-up after that rerun matched closely, but a smooth mountain slope still showed defined contour lines in Atlas where the reference is smooth tonal shading, so the Reference preset now keeps contour shading off entirely rather than merely fainter. The same rerun also showed the midtone lift had overcorrected: the whole map read far too white with detail contrast lost, so Reference was retuned back between the grey and washed-out tunings using the measured full-map percentiles. Both changes are unproven until the next rerun. The outlined Aurora in the reference is separate object rendering and is not reproduced by depth shading. Source triangle detail caps useful resolution; beyond it, higher resolution only smooths triangle edges. Pixel-centre sampling can alias thin features at 4096 that supersampling would catch, at linear cost. A cave roof within the 6 m surface band can still show through a surface hole; separating that needs surface classification at extraction time, which the imported tiles do not carry.
