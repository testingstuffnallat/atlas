# Mesh Depth

Mesh Depth shades the surface Depth Map from the imported terrain
mesh instead of the height grid. It is unfinished and off by
default.

## Turning it on

1. Settings, Unfinished, **Enable Mesh Depth**.
2. Import Data: tick **Mesh Depth Map** during a map import, or use
   **Generate Mesh Depth** beside an existing map import in Map
   Imports. No reimport is needed for an existing mesh.
3. Map, Options, **Mesh Depth** appears only while Enable Mesh
   Depth is on. It defaults on, so a valid sidecar is used as soon
   as the feature is enabled. Turning it off, or having no valid
   sidecar, falls back to the height grid with a note saying why.

Resolution is 4096, 8192 (default) or 12288. The memory budget
(128 MB to 4 GB, default 1024 MB) controls strip size and worker
count only; a smaller budget never lowers quality, it can just be
slower. Generation can take tens of seconds and uses temporary
triangle-bin disk space inside the chosen Atlas data folder, deleted
afterwards. Raw heights are 4 bytes per pixel before compression
(64 MB at 4096, 256 MB at 8192, about 576 MB at 12288); the stored
sidecar is compressed and its measured size is shown in Map Imports.

If generation fails or is cancelled after a map import, the map
import still counts as complete and a warning is shown. Explicit
generation for an existing import reports failure as failure.

## Sidecar

Heights live in `mesh-depth/` inside the map profile folder (or the
data root for the legacy map), inside the chosen Atlas data folder.
Strips are zlib-compressed i32 millimetre heights with a manifest
keying them to the mesh and surface-grid signatures, profile cell
size, resolution and format version. A changed mesh, surface grid,
geometry or format makes the sidecar stale; it is not shaded until
regenerated. Signature checks are sampled, so a change that keeps
the tile index, counts, bounds, cell size and file sizes identical
may not be detected.

Fresh and reset depth shading uses **Desktop New**. Generating a
sidecar never changes saved depth settings: a saved Reference,
Desktop Classic or custom setting shades the mesh exactly as saved,
and Reference remains an available preset. An older saved file that
contains the old full default object is indistinguishable from an
explicit choice and is preserved.

## Shading

Desktop, web and PNG export shade through the same preset maths.
The web map serves shaded PNGs from its image cache and never the
raw sidecar; it serves the map profile selected when the server
started, so restart the web map after switching profiles. Export
freezes the height source, sidecar identity and depth parameters
when queued, and fails rather than silently using the height grid
if the sidecar changed or is missing. Mesh Depth export cannot
combine with Terrain Textures.

Surface only. Cave layers need ceiling and floor interval
semantics, not a topmost raster, and stay on the height grid. The
sidecar contains the floating island top, so Render Floating
Island off falls back to the height grid. Terrain Textures keeps
its own rendering on desktop. The Aurora outline and authored
objects are object rendering and do not come from depth shading.

Finite terrain in void or world-edge biomes is preserved in the
sidecar and shaded. Trim Map Edge is the opt-in display mask on
desktop and export; it is never baked into the heights. The web map
has no Trim Map Edge toggle, so finite void terrain shows there.
The earlier prototype masked void cells to background, so old
prototype sidecars are treated as stale.

Desktop shading runs in the background and the texture side is
capped by the GPU texture limit; the sidecar resolution still
applies to web and export sampling.

## Limits

The detail tiles are a vertex-clustered viewing mesh containing
underground geometry. Mesh Depth keeps the topmost hit per column,
with hits far outside the imported surface height band filled from
the height grid and counted in the manifest. That is a safety net,
not proof of surface classification: a cave roof within the band
can still show through a genuine surface hole. Source triangle
detail caps useful resolution, and pixel-centre sampling can alias
thin features. See `docs/TARGETED_RULES.md` for the surface-band
rule and `docs/MESH_DEPTH_PROTOTYPE.md` for the prototype CLI.
