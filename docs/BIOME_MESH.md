# Biome Mesh

Biome Mesh rebuilds the surface biome raster as polygons. It is
unfinished and off by default.

## Turning it on

1. Settings, Unfinished, **Enable Biome Mesh**.
2. Map, Options, **Biome Mesh** appears only while Enable Biome
   Mesh is on. It defaults on, so the polygons are used as soon as
   the feature is enabled and the surface layer is showing.

No reimport is needed. The polygons are derived in the background
from the surface regions already loaded for the current map
profile; the raster keeps showing while they build, and the note
under the toggle says when they are ready, how many polygons there
are, and if a fill could not be triangulated exactly.

## What changes

Surface only, desktop 2D map only for now.

- **Fill.** With Biome Map on and Depth Map off, biome polygons
  are filled flat instead of the biome raster. With Depth Map on,
  the base becomes the neutral depth shading (height grid, or the
  Mesh Depth sidecar when that is in use) and the polygon fill is
  translucent over it, so biome colour comes from the polygons
  alone instead of the raster tint underneath. Terrain Textures
  keeps its own rendering with no polygon fill, matching Biome Map
  there. Trim Map Edge still cuts over the fill.
- **Borders.** Biome Borders draws the same shared boundary
  polylines the fill faces are built from, so border and fill
  edges coincide, at the same zoom-aware width as raster biome
  borders.
- **Highlights.** Hover and selected biome highlights are the
  biome's polygons, including holes, instead of a raster mask.
- **Picking.** Hover and click resolve the biome by polygon
  membership in the drawn faces, so picking agrees with the fill
  where smoothing moved a boundary across a raster cell corner. A
  point exactly on a shared boundary resolves to the lowest biome
  index among the faces containing it.

Every boundary between two biomes is smoothed once as a shared
branch, so neighbouring faces cannot gap or overlap. Junctions
where three or more biomes meet stay at their exact shared point.
Boundaries beside one-cell-wide peninsulas, islands and corridors
are smoothed much less, so thin features keep their width, tip and
most of their area.

## What does not change yet

- Land, cave, height-slice and small-cave layers use the raster.
- The web map, the 3D map and PNG exports use the raster,
  including their biome borders and picking. Export options do not
  gain a Biome Mesh row.
- Biome counts, inventories and object or slot classification
  still come from the imported raster and authored data, not from
  polygon area or membership.
- The crater/world outline still comes from the raster contour.
- Depth shading itself is unchanged; only the biome tint over it
  moves from raster pixels to polygons.
