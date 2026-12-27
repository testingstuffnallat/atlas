# Source layout and maintenance

Atlas is a Rust/egui desktop application with local Python and managed import helpers. Game files are inputs only; generated content belongs outside the source tree.

This document covers structural contracts that cut across features. Feature and data contracts are in [MAINTAINERS.md](MAINTAINERS.md), which also indexes the rest of `docs/`. The two overlap in their application-structure summaries; merging them is a separate decision, not done here.

## Application and maps

- `src/main.rs` declares modules and selects the normal app, benchmark or export-worker entry point.
- `src/app.rs` coordinates navigation, imports, preferences and shared save snapshots.
- `src/map_screen.rs` owns map state, saved-object indexes and inspection. Its `interaction` module draws the map panels and handles picking.
- `src/map3d.rs` coordinates asynchronous terrain loading and the viewer UI. Its modules own camera transforms, geometry decoding, scene construction, material bindings, visibility, OpenGL drawing, export and the base-planner viewport.
- Interface and rendering tests live beside their implementation in separate test modules.

Keep CPU parsing and calculations separate from OpenGL resource creation. OpenGL operations remain on the rendering thread. GPU resource destruction must retain the app's explicit shutdown and invalidation paths.

## Imported records

Deserialize stable inputs into named types at their loading boundary. `SurvivalRules`, `ScannerRules` and `BlueprintRoute` define the fields consumed by food and blueprint tools. Missing extracted values use `Option`; unknown must not become a numeric zero. Route kinds remain strings so an unfamiliar route does not prevent reading other imported routes.

Flexible game-specific tables and raw save records still use JSON values. Add typed records as consumers acquire stable schemas; retain compatibility with existing local imports and plans.

## Background jobs and dialogs

`worker::spawn` runs a single-result job and requests a repaint on completion or unwind. `worker::poll` distinguishes an unfinished job from a disconnected worker and clears terminal jobs. Views own the resulting errors and cancellation behavior.

`dialogs` owns platform-specific folder and plan pickers. Use its asynchronous entry point from UI code. Import progress and streamed terrain results retain their dedicated channels because they produce multiple messages or have explicit cancellation protocols.

Cold map-cache loading and initial map construction run on a worker so the window can render and other screens remain usable while all required data is validated and prepared. Terrain Grids/Mesh CPU preparation also runs off-thread; egui texture work remains coordinated with the UI/rendering context. A single previous composed grids/mesh view may be retained when its estimated CPU/GPU footprint is at most 128 MiB and its source-file stamps still match; larger views are not cached. Core data files are read concurrently with a four-worker limit, and the parsed catalogue is read directly from its file to avoid retaining an extra raw copy. These paths preserve full cache validation and all selected map layers.

## Persistence

Use `persistence::write_json` or `write_bytes` for replacement: serialize first, write a private temporary file beside the destination, flush it, then atomically replace the destination. Windows replacement uses `MoveFileExW`; Unix uses rename. Errors return to the caller.

Use `persistence::create_new` when a saved-plan name must never overwrite an existing plan. It reserves the filename and cleans up failed writes. `persistence::save` collects shutdown-time errors for display before exit; interactive actions should return errors to their view immediately.

## Validation and local delivery

Run the existing Rust suite and relevant Python tests after structural changes. The planner CPU benchmark records scene preparation and side-panel times, not complete GPU frame times. Keep formatting-only changes in a separate commit from behavior changes.

Build with `cargo build --release --locked`. Put local packages, evidence and downloaded tools under the Git-ignored `artefacts/` directory. Package on the target OS/CPU, run the release audit, sign the macOS bundle, and recreate its ZIP after signing. Commit locally; publish only when explicitly requested.

## Performance caches

The planner uses an immutable `PieceCatalog` with indexed aliases. Legacy connectivity uses spatial grid/socket candidates; explicit base memberships use spanning trees. Plan collections are shared until a write, with versions for geometry, groups and power caches. Selection is UI state, excluded from plan snapshots and geometry construction.

Crafting calculations are keyed by requested quantities and inventory revision/scope. Base Planning shares those model-level calculation and checklist caches, with its material selection rebuilt only after plan content changes. Catalog rows and category trees use precomputed search text and shared item records. Encyclopedia text is normalized once and search masks are rebuilt only when query/filter inputs change.

`icon_cache` decodes visible PNG icons on workers. It retains at most 512 entries and 32 MiB of decoded texture data per cache, with two pending decoders and a 128-pixel thumbnail limit. Cached hits perform no filesystem calls. Import revisions invalidate old entries.

`reference_cache` checks metadata and reloads changed reference files on workers. Unchanged documents retain their shared values, malformed replacements keep the previous valid value, and views expose refresh errors. Import completion explicitly requests a new check and discards older in-flight results. The planning cache mutex protects only state updates; disk reads and parsing happen outside it.
