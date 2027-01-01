# Mesh Depth

Mesh Depth shades the surface Depth Map from the imported terrain mesh instead of the height grid. It is unfinished and off by default. The sidecar path below is the shared desktop/export source; the Mesh Depth GPU prototype further down renders the desktop 2D viewport directly and needs no sidecar.

## Turning it on

1. Settings, Unfinished, **Mesh Depth**.
2. Import Data: tick **Mesh Depth** for a Terrain Mesh during import, or use **Generate Mesh Depth** beside that mesh in Map Imports. Missing mesh/grids prerequisites are auto-included.
3. Map, Options, **Mesh Depth** appears only while Mesh Depth is on. It defaults on, so a valid sidecar is used as soon as the feature is enabled. Turning it off, or having no valid sidecar, falls back to the height grid with a note saying why.

Resolution is 4096, 8192 (default) or 12288. The memory budget (128 MB to 4 GB, default 1024 MB) controls strip size and worker count only; a smaller budget never lowers quality, it can just be slower. Generation can take tens of seconds and uses temporary triangle-bin disk space inside the chosen Atlas data folder, deleted afterwards. Raw heights are 4 bytes per pixel before compression (64 MiB at 4096, 256 MiB at 8192, about 576 MiB at 12288); the stored sidecar is compressed and its measured size is shown in Map Imports.

If generation fails or is cancelled after a map import, the map import still counts as complete and a warning is shown. Explicit generation for an existing import reports failure as failure.

## Sidecar

Heights live in `map-artifacts/mesh-depth/<mesh>--<grid>/` inside the chosen Atlas data folder, keyed to that exact mesh and grids pair. Strips are zlib-compressed i32 millimetre heights with a manifest keying them to the mesh and surface-grid signatures, mesh cell size, resolution and format version. A changed mesh, surface grid, geometry or format makes the sidecar stale; it is not shaded until regenerated. Signature checks are sampled, so a change that keeps the tile index, counts, bounds, cell size and file sizes identical may not be detected.

Fresh and reset depth shading uses **Desktop Classic**. Generating a sidecar never changes saved depth settings: a saved Reference, Desktop Classic or custom setting shades the mesh exactly as saved, and Reference remains an available preset. An older saved file that contains the old full default object is indistinguishable from an explicit choice and is preserved.

## Shading

Desktop and PNG export shade through the same preset maths. The web map does not use Mesh Depth for now and always shades from the height grid, even when desktop Mesh Depth is enabled or a sidecar exists. Export freezes the height source, sidecar identity and depth parameters when queued, and fails rather than silently using the height grid if the sidecar changed or is missing. Mesh Depth export cannot combine with Terrain Textures.

Surface only. Cave layers need ceiling and floor interval semantics, not a topmost raster, and stay on the height grid. The sidecar contains the floating island top, so Render Floating Island off falls back to the height grid. Terrain Textures keeps its own rendering on desktop. The Aurora outline and authored objects are object rendering and do not come from depth shading.

Finite terrain in void or world-edge biomes is preserved in the sidecar and shaded. Trim Map Edge is the opt-in display mask on desktop, web, and export; it is never baked into the heights. The web map mirrors the desktop default of Trim Map Edge off. The earlier prototype masked void cells to background, so old prototype sidecars are treated as stale.

Desktop shading runs in the background and the texture side is capped by the GPU texture limit; the sidecar resolution still applies to export sampling.

## Mesh Depth GPU prototype

Settings, Unfinished, **Mesh Depth GPU** (only while Mesh Depth
is on) shades the desktop 2D surface Depth Map from the terrain
mesh on the GPU at viewport resolution. No sidecar is needed.
The Map Options **Mesh Depth** toggle still applies, Terrain
Textures still wins, and Terrain LOD still controls detail-tile
streaming. While tiles or the mesh load, and on any GPU setup
failure, the map falls back to the sidecar, then the height
grid; the Map Options note reports GPU tile count, loading or
fallback. Turning the checkbox off falls back immediately.

Each frame renders the overview and detail mesh top-down keeping
the topmost height inside the same surface-grid 3x3 band
(6 m margin) the sidecar selection uses, fills no-hit pixels
from the surface grid, edge-aware smooths the selected heights,
then shades with the same preset maths, relief range, pigment,
backgrounds and Colour Depth ramp as the sidecar. Trim Map Edge
remains the screen-space mask over the result. Cave layers,
export, the web map and the 3D map are unchanged and never use
this path; the sidecar remains their height source and the
desktop fallback.

Known differences from the sidecar, to judge in visual A/B:
heights are sampled per viewport pixel, so zoomed out the mesh
aliases where the sidecar shades from its full resolution, and
zoomed in there is no detail beyond the imported triangles.
Detail-tile coverage follows Terrain LOD, so LOD boundaries and
overview/detail depth seams can show where the sidecar is
uniform. The band test runs per fragment against the grid cell
under that fragment, not per sidecar pixel centre. Smoothing
radius is clamped to 1-4 viewport pixels, so its metre radius
changes with zoom instead of staying near 1 m. Pigment is grid
resolution in both paths. Relief samples clamp at the viewport
edge where the sidecar reads a halo. Output is 1x viewport
resolution with no supersampling. Pigment and the relief range
use the desktop surface regions, including batch biome
overrides, where the sidecar uses the raw biome raster, so
pigment can differ near overrides.

## Limits

The detail tiles are a vertex-clustered viewing mesh containing underground geometry. Mesh Depth keeps the topmost hit per column, with hits far outside the imported surface height band filled from the height grid and counted in the manifest. That is a safety net, not proof of surface classification: a cave roof within the band can still show through a genuine surface hole. Source triangle detail caps useful resolution, and pixel-centre sampling can alias thin features. See `docs/TARGETED_RULES.md` for the surface-band rule and `docs/MESH_DEPTH_PROTOTYPE.md` for the prototype CLI.
