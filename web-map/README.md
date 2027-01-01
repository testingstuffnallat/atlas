# Atlas web map

A local, browser version of the Atlas Desktop Map, including most features such as layers, options, overlays, grids, objects, slots, and markers.
The web map excludes themes, textures, debug settings, unfinished features, object models and renders, save data, small caves, height slice, and exports. 
Layers render at 1024px by default but can be set t0 2048px and 4096x if required.

## How it runs
In Atlas, open Settings → Debug and start the web map server. Atlas serves these files itself on `127.0.0.1` and builds every response at runtime from the map data you already imported; nothing game-derived is compiled into Atlas or committed to this folder. Stop the server from the same Debug section though closing Atlas also stops it.

The page is plain HTML, CSS and JavaScript with no dependencies, so the files here can be read and edited directly. They are embedded into the Atlas binary at build time (the UI code only, never game data) so packaged builds do not need this folder beside the app.
