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

## Authored volumes and the raster

The game also authors `AtmosphereVolume` prefabs carrying an
`overrideBiome` name and a priority. A probe of both installs on
24 December 2026 found 685 such prefab definitions (284 in
Subnautica, 401 in Below Zero; 219 are byte-identical definitions
shipped in both games, so the counts are definitions, not placed
volumes). Most name cave, interior, wreck or thermal subtypes rather
than surface biomes, and 36 name no biome at all. The probe recovered
no placement, transform or collider for any of them, so it could not
compare authored volumes against the biome raster at all: zero cells
were sampled. Prefab definitions alone therefore cannot replace or
correct the raster, and Biome Mesh remains a reconstruction of the
raster (native resolution 1024 by 1024 cells over 4096 m, so 4 m per
cell before profile upscaling).

Placed volumes are a different source. The streamed batch and cell
trees the importer already decodes carry world transforms, and world
import now records placed `AtmosphereVolume` instances in
`extraction-report.json`: classId and prefab, source, position,
scale, and the raw component fields aggregated by field number.
Identifying which field is `overrideBiome` and which is priority
against the prefab evidence, then joining each placed instance to its
prefab collider shape, is what would make authored biome geometry
measurable against the raster. Until a reimport provides that, no
conclusion about authored-versus-raster agreement is available, and
the existing authored evidence stays the 160 m batch `overrideBiome`
tags behind the cave layers, which are membership tags, not volume
contours.
