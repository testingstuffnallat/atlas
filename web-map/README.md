# Atlas web map

A local, browser version of the Atlas 2D map: biome and depth layers,
placed objects, spawn slots, authored sites, custom markers and Go To.

Layout mirrors the desktop Map: Display Panel and Information
Panel toggles at the right of the toolbar, Display Panel (Markers,
Map with Options, Grids, Overlays and Scanner Room Coverage
subsections, Object Filters, Objects, and Go To pinned below the
scrolling sections), centre map with a one-row footer (Fit Map at
the left, Objects/Spawn Slots/Shown counter centred, no Export Map PNG because
export is desktop-only), and Information Panel (Object Data with Back/Forward Inspect history
and Technical Details for Object, Slot and Site-Pin picks, Biome,
Biome). Biome Legend and Marker Colours are floating icon
buttons at the bottom-right of the map viewport, as on desktop.
Saved-data Inspect is desktop-only. Objects use the desktop
category grouping, merged variants, placed/spawn-slot counts, search,
capability filters and category checkboxes. Authored sites follow
the selected object prefabs, as on desktop; there is no separate
Sites toggle.

Grids include Grid, Batch Grid, Coordinate Grid, Scanner Terrain Grid,
Import Tile Grid, Cave Batch Grid, Height Slice Grid, Scanner
Coverage Grid, Spawn Slot Density Grid and World Edge/Void Grid,
matching desktop, and a grid the import cannot draw is disabled
upfront with its reason on both. Scanner Terrain Grid lines and
labels count from the imported world origin. The four derived grids use Atlas-derived 128 m cells counted
from that origin: dominant 100 m surface height band among non-void
samples, placed-scanner discs clipped to the cells they reach with
reaching-scanner count and covered-cell percentage labels, eligible
spawn slot count per cell, and void-biome sample fraction.
Overlays include Biome Highlights (hover and selected biome, on by
default, turning it off keeps biome information and selection),
Biome Borders, Outline Crater/World Edge,
Radiation Radius, Explosion Damage Radius, Sea Treader Path and
Grazing Zones, Lifepod Possible Start Area, Vehicle Bay Exclusion Zone,
Aurora Shape (before/after), Render Floating Island, and Scanner Room
Coverage with placeable scanners. Availability follows the game and
the imported data, as on desktop.

With Biome Map and Depth Map both on, biome tinting applies over
every depth preset, including neutral Reference and Flat Depth,
matching desktop; turning Biome Map off returns the preset's
neutral grey depth shading. Colour Depth sits beneath Depth Map
and is mutually exclusive with Biome Map, as on desktop: enabling
it bakes the Colour Depth preset, and disabling it or enabling
Biome Map bakes the previous depth parameters again. The page
toggles are page-local and never change desktop state, and the
page follows the desktop Colour Depth state when that changes.

Mesh Depth and Biome Mesh are desktop-only: the web map always shades
depth from the height grid and draws the biome raster, even when those
desktop features are enabled for the profile. The server snapshot is
the profile selected when it started. Trim Map Edge (off by default)
and Terrain LOD (on by default) mirror the desktop toggles: Trim cuts
the layer image at the surface void-biome edge, and turning Terrain
LOD off loads the layer at the full 4096px detail the server serves
instead of the selected Layer Resolution.

Excluded, by request or because the data is not served: themes
(Atlas Dark palette only), terrain textures, Depth Map Settings
(desktop only; the web map still renders the shared applied depth
state and polls its version), object models and Object Renders, save
data and the Save Data section, Small Caves and Height Slice derived
views, brine pools, temperature, Precursor Arches, and export. Layer
images default to 1024px, with 2048px and 4096px options for sharper
deep zoom. Markers, scanners and visited state are browser
localStorage, not synced with desktop pins, scanners or visited
state. The Aurora overlay is the authored footprint polygon, not
the excluded object model.

## How it runs

There is no build step and no hosted copy. In Atlas, open
Settings → Debug and start the web map server. Atlas serves these
files itself on `127.0.0.1` and builds every response at runtime from
the map data you already imported; nothing game-derived is compiled
into Atlas or committed to this folder. Stop the server from the same
Debug section; closing Atlas also stops it.

The page is plain HTML, CSS and JavaScript with no dependencies, so
the files here can be read and edited directly. They are embedded
into the Atlas binary at build time (the UI code only, never game
data) so packaged builds do not need this folder beside the app.
