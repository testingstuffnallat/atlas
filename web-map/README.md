# Atlas web map

A local, browser version of the Atlas 2D map: biome and depth layers,
placed objects, spawn slots, authored sites, custom markers and Go To.

Layout mirrors the desktop Map: Explore panel (Markers, Map,
Overlays, Scanner Room Coverage, Object Filters, Objects, Goto),
centre map with footer counts, and Information panel (Biome, Object
Data, Marker Colours, Biome Legend).

Overlays include Grid, Biome Borders, Outline Crater/World Edge,
Radiation Radius, Explosion Damage Radius, Sea Treader Path and
Grazing Zones, Lifepod 5 Start Area, Vehicle Bay Exclusion Zone,
Aurora (before/after), Render Floating Island, and Scanner Room
Coverage with placeable scanners. Availability follows the game and
the imported data, as on desktop.

Excluded, by request or because the data is not served: themes
(Atlas Dark palette only), terrain textures and their toggles
(Terrain LOD, Trim Map Edge, Smooth Edges), object models and Object
Renders, save data and the Save Data section, Small Caves and Height
Slice derived views, brine pools, temperature, alien arches, and
export. Layer images default to 1024px, with 2048px and 4096px
options for sharper deep zoom. Markers and scanners are browser
localStorage, not synced with desktop pins or scanners.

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
