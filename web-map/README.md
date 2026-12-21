# Atlas web map

A local, browser version of the Atlas 2D map: biome and depth layers,
placed objects, spawn slots, authored sites, custom markers and Go To.

It deliberately excludes terrain textures, object models and save data.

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
