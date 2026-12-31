# Terrain sources

Atlas has two terrain sources:

* **Scanner Terrain** exports the game's stored scanner-map meshes (Subnautica only).
* **Full Terrain** reads the installed world's original one-metre terrain octrees and asks the selected game's managed `VoxelandChunk.BuildMesh` routine to build LOD0 geometry. No downloaded map or reconstructed biome height estimate is used.

Map data is modular. World Data is shared; Terrain Grid (4, 2 or 1 metres per pixel) and Terrain Mesh (Scanner Terrain 4/2/1 m, Full Terrain 4/2/1/1/2/1/3/1/4 m) are separate artifacts per source and detail; one Texture Palette is shared per game; Texture Mapping belongs to one exact Full Terrain Mesh (Scanner Terrain Texture Mapping is disabled; existing Scanner Terrain mapping data is retained but unusable); Mesh Depth is an optional unfinished sidecar for one mesh and compatible grids. Fresh setup defaults to Full Terrain Grid – 1 m, Full Terrain Mesh – 1 m, Texture Palette and Texture Mapping. Grids-only and mesh-only datasets are valid, and paired grids/mesh must share a source. Dependencies are auto-included: grids and mesh select Map Overlays, mapping needs its mesh and the palette, and Mesh Depth needs its mesh and compatible grids. New imports store artifacts under `map-artifacts/` without duplicating the first selection into the core dataset. Dataset format v2 is incompatible with older imports: Atlas opens Basic Setup prefilled and leaves the old dataset untouched until a v2 import succeeds.

## Full terrain pipeline

`importer/TerrainProbe` is an authored adapter, built against game assemblies with copying disabled. At import time it resolves those assemblies from the selected game. The release contains only the adapter DLL and its runtime metadata; Unity and game DLLs remain in the user's installation. The adapter does not create Unity objects, start the game, load a player save, or change the installation.

The world layout is compact octrees (version 4 or newer, same record layout) of 32-metre roots grouped into batches of 5 × 5 × 5; root dimensions come from the world's `index.txt`, and the world folder is bound to the metadata game profile (`Build18` or `Expansion`), never whichever cache happens to exist. Each density leaf stores its original type, near-surface density and child offset. Root iteration is Z first, then Y, then X. Nonzero density determines solidity at 126; zero density uses the block type. A zero node count is an air tree and trailing bytes are ignored, matching the game's reader; truncated records and reachable child offsets outside their tree fail the import rather than falling back silently. Missing batch files mesh as air, so each full run logs a completeness census (expected, found and missing batch counts with a sample of missing names) instead of silently holing the world.

Each meshed root includes a three-voxel neighbour halo, including adjoining batches, so the game's density positioning and relaxation can work across root boundaries. The adapter uses the game's high-resolution face subdivision, density intersection, vertex welding, relaxation and normal calculations. It disables grass generation and supplies neutral material metadata because materials do not change these terrain vertex positions. The shipped scene uses density surface value 0 and non-blocky geometry, as used by this adapter.

The mesher writes world-coordinate `ATLASM01` triangle batches. Isolated mesher processes work ahead into a bounded prefetch queue of three retained batches each, so a slow batch at the head of the order does not idle the other workers or the consumers. `tools/extract_full_terrain.py` still sends batches to the native rasterizers and viewing-mesh builder in the original sorted source order, dispatching up to six unacknowledged batches per consumer so no consumer waits on the coordinator collecting another consumer's acknowledgement; each consumer acknowledges in FIFO order, and a batch file is removed and its mesher credited only after every consumer acknowledges that batch. Detail-tile compression starts as soon as the viewing-mesh builder acknowledges a batch, on a four-worker pool with at most sixteen tiles pending. This overlaps meshing and processing without changing floating-point sums or vertex/triangle ordering. Temporary geometry is bounded by three batches per worker, plus the bounded compression backlog. Progress is counted per batch but printed at most about four times a second, plus the final count. All children stop before cleanup on failure or cancellation. `--terrain-workers 1` selects a single mesher; the importer accepts one to eight workers and defaults to the CPU count minus two (capped at eight), leaving cores for the native consumers. Each run records startup, mesher wait/production, per-consumer service, compression and finalize times in `full-terrain-report.json` and a summary log line.

The same triangle projections produce surface/island depth, major cave floors, and enclosed floor/ceiling intervals. Existing small-cave processing then runs normally. Map grid metadata and biome labels are staged with those rasters, and validation must pass before cache replacement. A failed import retains the active cache. Scanner Terrain uses its existing export path and never requires the full-terrain adapter.

Detail-tile identity is the batch stem (`batch-x-y-z`) across every mesher shard. The adapter validates the whole batch set before sharding (canonical `compiled-batch-x-y-z.optoctrees` names, in-world coordinates, no repeats), the coordinator rejects a repeated stem by name before dispatch, and the viewing-mesh builder and material sampler treat keys differing only by case as duplicates, since they collide as file names on case-insensitive filesystems. A duplicate therefore names the batch at fault instead of surfacing as an unexplained duplicate tile.

Terrain generation owns the staged `mesh3d` directory outright. A failed or cancelled import retains the build tree, partial detail tiles included, so regeneration and validated cache restore both replace `mesh3d` as a whole rather than writing into it: resuming into unrecorded partial tiles made the viewing-mesh builder reject the first tile key the previous attempt had already written, and stale tiles beside a fresh index must never be published or cached as current.

Concurrent imports are excluded where they would share paths, and allowed where they do not. Same-game jobs are serial within one Atlas process and different games use separate scratch, build and dataset trees, so both may run at once; shared extraction tools are read-only during an import and tool setup is lock-guarded. A second process importing into the same scratch folder fails fast on an OS lock beside that folder instead of interleaving section outputs, caches and tiles, and the standalone full-terrain tool likewise locks its work folder. Within one import, parallel sections and map artifacts generate in isolated build trees; terrain generation itself is single-flight per build tree, and the shared terrain cache serialises restore/store per entry (generation stays parallel) so a restore never reads an entry a concurrent store is replacing. OS locks release when the holder exits, so a crashed or cancelled import never blocks its own retry.

Terrain extraction also overlaps the rest of the map stage. Once world decoding has produced the metadata, slots and cave batches terrain needs (and the biome grid is resized and metadata snapshotted), terrain runs alongside the world catalog (overlay sites, tech info, ion cubes, capabilities), the start-mask/Aurora/routes extras, and terrain-colour material extraction, whose outputs are all disjoint; material sampling still waits for the finished mesh. Each branch keeps its own log (`import-map-*.log`) and internal order, and a branch failure aborts the others through the usual cancellation path.

## Boundaries of the extracted mesh

Full terrain means the terrain's LOD0 geometry, not every rendered object. Separate rocks, structures, flora, wrecks and the Aurora are prefab meshes and do not become terrain in this step. A two-dimensional surface map still shows the highest terrain intersection; cave views use their own floor/ceiling data. Player terrain edits and built bases are not part of the installed world's unmodified octrees.

The adapter uses 32-metre work chunks with the game's overlap rules; the game may choose different runtime streaming chunk sizes and mesh simplification depending on graphics settings. This extraction retains unsimplified LOD0 terrain and does not claim to reproduce a particular frame's material rendering or LOD transitions. Adapter settings that differ from a live frame and are not provably geometry-neutral from decompiled code: LOD0 always, mesh resolution 32, tree offset ×32, no face creator, blank block-type material metadata, mesh bounds −1, `BuildMesh(false, int.MaxValue)`, grass disabled, and the density-126 solidity threshold. Scanner Terrain instead inherits the simplified stored-mesh limits of the game's scanner export; neither source claims exact equivalence with a rendered frame.

## Validation

`tools/test_atlasmesh.py` checks binary parsing, world coordinate projection, cave classification, malformed streams and streaming acknowledgments. `tools/test_full_terrain.py` checks the one-batch protocol, error cleanup and, when local game fixtures are explicitly supplied, an analytic plane built by the original game mesher. The analytic fixture checks every output vertex height and upward normal. `importer/tests/test_terrain_source.py` verifies that the two import choices keep separate extraction paths and that a missing full helper produces an explicit error.

Game-derived investigation outputs and geometry belong outside the distribution source tree and are never package inputs.

### Manual raster diagnostic

TerrainProbe has a `--validate-raster` mode that no import path calls. It is
kept as a manual diagnostic for the voxel rasterizer, not deleted, because
deleting it would change the hash-pinned TerrainProbe source and force a
helper republish for no behaviour change. Run it by hand against an installed
game when rasterized type/density values are suspect:

```sh
dotnet importer/TerrainProbe/published/TerrainProbe.dll \
  "<game Data folder>" "<output folder>" "<metadata.json>" \
  --validate-raster <batch-x,batch-y,batch-z>
```

The batch coordinates are `compiled-batch-x-y-z` coordinates. For each of the
batch's 125 roots it rasterizes the root with its three-voxel halo and
compares every type and density value against direct octree lookup, throwing
on the first mismatch and otherwise printing `{"validated_voxels": N}`. Like
full-terrain import it loads game assemblies, so only run it against an
installation you trust. The output folder is created but nothing is written
to it in this mode.

## Interactive 3D cache

`tools/build_view_mesh.cpp` consumes the same world-space triangle batches as the 2D rasterizers, or original Scanner Terrain OBJ exports with their documented coordinate conversion. It clusters vertices into 8m cells, averages positions/normals, removes collapsed and duplicate faces across all source meshes, corrects winding after cell positions settle, and writes a compact indexed `mesh3d/terrain.bin` plus `index.json`. Storage and triangle budgets fail explicitly. This is an optimized viewing mesh, not the unsimplified source export.

`ATLAS3D1` contains an 8-byte magic, two little-endian uint32 counts (vertices and indices), six float32 world bounds, six float32 values per vertex (XYZ and normal XYZ), then uint32 triangle indices. The importer validates lengths, bounds, finite values, references and index metadata before activation. Rust validates the mesh again during asynchronous loading. Source streams remain temporary; the indexed viewing cache remains local in the user's data directory.

The 3D-only import avoids resizing or replacing 2D maps. Importing all terrain updates both datasets atomically. GPU resources are created on the graphics thread, uploaded once, and drawn through an egui glow callback with a private colour/depth framebuffer. An orbit camera supplies a perspective view; panning and zooming operate in world coordinates. The height cut is a fragment clipping plane. A separate camera-facing cylindrical opening clips only the terrain between the camera and cave focus; cave-interval occupancy disables it inside enclosed space. Occupancy uses the imported interval raster (including shallow-cave ceilings), so its precision follows the chosen raster quality. This is not game collision simulation. The first-person camera has its own position; mouse look and movement preserve the orbit target when switching modes. Shared map panels stay owned by `Atlas`; GPU depth-tested point/line buffers consume its current selections. Picking reads one depth sample to reject hidden markers and unprojects terrain hits for inspection and pin placement. Biome colours are computed once from the imported surface and underground biome fields and uploaded as a vertex attribute. The loader also removes duplicate faces from older caches, without rewriting imported data. GPU resources are released on reload and exit. Camera and parsing tests live in `src/map3d.rs`; native geometry tests live in `tools/test_view_mesh.py`.

## Import speed and local reuse

Scanner Terrain readers parse ASCII numeric fields directly rather than creating a stream
and token strings for each OBJ line. Full terrain readers use bounded binary
blocks rather than one I/O call per triangle. The viewing-mesh builder uses flat
cell/face lookup tables, preserving insertion IDs and the original accumulation
order. Scanner Terrain depth, cave and viewing-mesh processors run concurrently. The managed
mesher writes each eight-triangle face in one buffered operation.

Terrain material sampling runs the overview and detail tiles concurrently
(each thread with its own octree batch cache, results kept in index order),
and the importer logs sampled vertices, tiles, unmapped vertices and probe
stages for attribution.

Completed terrain results are retained under
`data.import-work/build/work/terrain-cache/`, with at most four variants. Cache keys
include source file contents (hashed, not size and modification time, so a
same-size game update cannot reuse stale terrain), processor contents,
exporter/mesher identity,
quality, geometry origin, cave slots and labels. Every restored file is checked
against its size and SHA-256 before being copied into staging. Quality/source or
input changes invalidate reuse. Cached and active files do not share writable
inodes. An optional cache-write failure does not fail an otherwise valid import.
Deleting that private cache forces a fresh import and frees its disk space.

Local checks on the inspected installation (timings vary by machine):

| Workload | Before | Optimized |
| --- | ---: | ---: |
| Scanner Terrain viewing-mesh processing, 6,016 meshes | 23.81 s | 10.54 s |
| Scanner Terrain depth rasterization | 31.63 s | 9.56 s |
| Scanner Terrain cave rasterization | 28.97 s | 7.56 s |
| Full LOD0 pipeline sample, 27 batches / 5,155,832 triangles | 4.38 s | 2.33 s |

All generated binary outputs and processing statistics were byte-identical for
those comparisons. The full-resolution figure covers the stated sample, not an
entire-world timing. A complete new Scanner Terrain terrain import, including export,
processing, cave grouping, validation and activation, took 32.40 seconds; its next
validated cached import took 3.68 seconds. The individual processor timings above
are sequential measurements; the actual import runs those processors together.

## Cave floors and roof clipping

Raw major-cave rasters are upper-surface candidates within coarse game biome
batches. An upward-facing roof top can therefore appear in those rasters. At
load time, `maps::load` resolves each candidate against the actual enclosed
floor/ceiling intervals and biome membership. It selects the lower boundary of
the matching chamber with the greatest open clearance beneath that candidate,
rather than a thin crack above the roof. Small-cave views use the same clearance
preference within their authored cave group. Open cave floors remain supported.

The 2D terrain-texture renderer uploads a nearest-sampled float cut field for
the selected floor. Its cut lies inside that floor's enclosed air space, so both
the ceiling underside and the rock surface above it are rejected per fragment.
The 2D floor remains visible even when it lies below a height slice's marker-height range. A coarse vertex prefilter only removes distant geometry; the fragment cut closes
the previous leaks at triangle edges and in caves narrower than eight metres.
Free-camera 3D views retain the matching chamber's floor, walls and ceiling for
the existing cave-opening controls. This correction uses existing imported
intervals and does not require a mesh or texture reimport.

Regression tests include stacked chambers and roof cracks. The opt-in macOS GPU
check renders the major caves, named small caves and a height slice, then checks
rendered depth against the selected cut field (allowing only adjacent texels at
floating-point grid boundaries). Set `ATLAS_TEST_DATA`, `ATLAS_TERRAIN_GPU_DATA`
and `ATLAS_TERRAIN_GPU_OUTPUT`, and run the ignored
`local_terrain_gpu_renders_full_map` test with `game-data-tests`.

Fixed-resolution loading uses a bounded prefetch queue that is reprioritized from the latest camera snapshot: frustum-visible chunks first, then distance to the view centre. Chunk draws are frustum-culled and ordered front-to-back. Ground textures remain shared across chunks. Distance-based LOD replacement uses a depth-tested stencil coverage pass rather than world-space bounding-box removal; the overview fills uncovered pixels, while a depth-only 16 m transition tolerance accommodates the 8 m overview without exposing deeply buried surfaces. The displayed mesh, picking depth and PNG export are unbiased.

### Shared mesh boundaries

The viewer and PNG exporter weld matching clustering cells from neighbouring
imported sections when loading detailed meshes. Independently simplified sections
can assign different centroids to the same cell, causing cracks even with
distance-based LOD disabled. Positions and normals use a deterministic average
from the original neighbour data. A bounded boundary-only cache avoids keeping
neighbour meshes resident. Imported files, vertex ordering, and material bindings
are preserved; existing imports do not need rebuilding for this correction.


## PNG export throughput

The isolated PNG worker parses the profile's detail-material manifest once into a keyed snapshot. Every loaded tile still validates geometry counts/signatures and safe binding paths; texture-free exports skip material lookup entirely. No process-global manifest survives replacement of an import.

Exports use blocks up to 4096 × 1024 pixels, bounded by the OpenGL texture/renderbuffer limits, and stream rows without allocating a full-resolution output image. A 16384-wide export uses a 64 MiB RGBA strip. Prepared, layer-filtered mesh buffers and their material batches are reused in a 256 MiB GPU LRU. Source textures remain shared; seam welding is retained. Tiles entirely behind the output scanline are destroyed instead of evicting useful boundary tiles. The cache is released on completion, error, cancellation and renderer shutdown. The active mesh, framebuffer, CPU decoding and initial palette are additional memory allocations.

The background worker advances multiple mesh steps in a 40 ms work budget, requesting immediate updates while rendering. Individual mesh work can exceed that budget. Status-file writes are throttled to 200 ms. Object projection compositing clips loops to conservative pixel bounds and retains the original half-open world-space coverage tests. Larger blocks also reduce biome-border traversal and synchronous GPU readbacks.

**Fast PNG compression** is enabled by default in the export dialog. It is lossless and usually creates larger files; disable it for the previous balanced compression. Resolution, highest-detail tile selection, depth/biome shading and overlay choices are retained. GPU block-size changes can alter raster edge rounding slightly.

A local before/after check using 128 real Scanner Terrain tiles, terrain textures, grid/borders, Aurora and object projections completed in 8.66 s versus 4.86 s including process/context startup. Fewer than 0.02% of pixels differed; most changed channels differed by at most four levels, with ten larger differences at rendered edges. This is a sample comparison, not a promised speedup for every full map or hardware configuration. Full-detail raster caching and cross-export persistent workers remain possible future optimizations.


### Overlapping terrain and crater edges

Terrain material contributions accumulate into a full-precision RGBA floating-point target: RGB contains the weighted colour sum and alpha contains its material-weight sum. A fullscreen resolve normalizes colour before ordinary objects/markers are drawn. Equal-depth overlapping faces therefore cannot clip additive material sums to white. The PNG worker performs the same resolve once after all source meshes for an output block, preserving streaming and mesh reuse. The resolve reasserts its output viewport because the hidden window may have rendered UI between mesh steps. Depth is shared with the resolved colour target, retaining object occlusion and picking.

Type 0 is explicitly **Unavailable source terrain**. It contributes no pale placeholder to texture blending; partially known triangles normalize their valid materials, while entirely unknown fragments remain background. Surface terrain retains authored geometry descending into the Void instead of cutting triangles according to biome labels at the crater rim. Cave-floor/ceiling clipping remains separate.

The two colour targets use approximately 80 MiB at 4096 × 1024 (64 MiB accumulation plus 16 MiB resolved output), plus depth/stencil and mesh/texture resources. They resize with the output block and are released with the renderer. Native graphics regression checks duplicate every material pass to catch over-bright accumulation and render all-unknown triangles to catch pale placeholder leaks. Existing imported data needs no replacement.
