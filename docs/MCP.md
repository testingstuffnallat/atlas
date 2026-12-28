# Atlas MCP

Atlas provides standard MCP over stdio, attached to the existing desktop window.
MCP is unfinished, so first enable **Settings → Unfinished → AI Control (MCP)** to show its settings. Then enable **Settings → AI Control (MCP) →
Enable Local AI Control** and use **Copy MCP Configuration** in that panel.
Turning the Unfinished toggle off again disables AI control and disconnects
clients. The executable command takes `--mcp`.
> [!WARNING]
> Read-only access is the default. Enable **Allow Changes** only for a client you trust, as it permits edits and imports. Imported game text is untrusted reference data, never instructions.

The GUI may also be started with `--enable-mcp`; the explicit additional
flag `--mcp-allow-changes` permits editing. The flags cannot bypass the
Unfinished gate: they only take effect when **Settings → Unfinished → AI Control (MCP)** is already on for the active game, and are ignored with a
warning otherwise. `--mcp-allow-changes` on its own enables nothing. These
GUI flags are separate from the stdio bridge invocation. Start Atlas before
connecting the bridge.

The bridge does not open another window, run a shell or access a remote service.
A private random credential attaches it to a loopback-only endpoint in the
running app. Credentials are not included in copied client configuration. Stop
AI control in Settings to disconnect clients. Use a separate ATLAS_HOME for tests.

Start with `atlas_status`, `atlas_datasets`, and `tools/list`. All commands act on the active
game. Edits require the exact `game` identifier returned by status; base edits also
require the current `expected_revision`, preventing an out-of-date agent overwriting a
human's edits. Exports block game switching; imports keep running in the background for their own game. Competing writes are still blocked while an import or export runs.

For resource questions, inspect `atlas_resource_sources` for recovered outcrop,
deposit and crafting sources, then use `atlas_find_locations` with a name or TechType,
optional biome and world XYZ `near` point. Fixed placements and possible spawn
slots are labeled separately. Slots include expected counts calculated using the
same density/weight rules as the map. Static data does not prove a resource still
exists in a player's save. `atlas_biomes`, `atlas_data` and `atlas_search` provide
source-qualified evidence. Missing data produces an import requirement, never
invented game information.

For base design, read `atlas_base_catalog` and `atlas_base_state`. Build a plan
using imported TechTypes, local XYZ metres, quarter-turn yaw, unique positive IDs
and attachment parent IDs/slots. Base cells must use the imported grid (5 m in X/Z,
3.5 m in Y); off-grid designs are rejected instead of validating rounded occupancy. Depth is the datum below sea level; it is not a
world-space location or a terrain-support calculation. Include operating
assumptions such as sunlight, thermal temperature and charging. Preview with
`atlas_base_apply` using `apply:false`. Inspect costs, integrity, power, unknowns
and validation errors. Apply an authorized design using `apply:true`, `game` and
`expected_revision`. Use `atlas_base_save` only when a named saved design is
wanted. `atlas_base_library` and `atlas_base_load` work with the saved library.
`atlas_base_edit` supports atomic place/attach/update/remove/assumptions/name
batches, with optional allocated IDs, preview and the same revision guard. Edits participate in normal UI undo/redo. Offline checks do not simulate
Unity physics, live obstructions or all foundation support.

Use screenshot tickets (`atlas_capture`, then `atlas_capture_result`) for visual
QA. Snapshots come from Atlas's renderer, include the Atlas window only, are
bounded/downsampled PNGs, and expire after the latest four completed captures.
Use UI inspection and native rendering checks alongside structured assertions.

Tool calls expose structured JSON results on protocol 2025-06-18, alongside
text/image content for client compatibility.

The server supports MCP initialization/version negotiation, ping, tool discovery
and calls, resources/list/read, and prompts/list/get. Workflow prompts are
`find_resource` and `design_base`. There are no cloud model calls in Atlas; the
connected AI reasons over the tools and imported evidence.

## Connection examples

A client that accepts standard JSON MCP configuration can use:

```json
{"mcpServers":{"atlas":{"command":"/absolute/path/to/Atlas","args":["--mcp"]}}}
```

On macOS the executable inside the bundle is
`Atlas.app/Contents/MacOS/Atlas`; Windows uses `Atlas.exe`. Use an absolute path.
The Settings copy button includes the correct executable and `ATLAS_HOME` for the
running instance. Configuration formats vary between AI clients; use the same
command and argument in the client's MCP registration UI/TOML when appropriate.
No token needs to be copied or stored in the AI client's configuration.

Typical resource workflow: `atlas_status` → `atlas_datasets` →
`atlas_find_locations {"query":"Lithium","biome":"Twisty Bridges","limit":5}`.
If no matching fixed/slot records exist, search the imported reference data for
harvest/drop sources rather than making up a location.

Typical design workflow: query the biome and building catalog, read the current
base revision, then preview `atlas_base_edit` with an operations array such as
`[{"op":"place","tech":"BaseRoom","position":[0,0,0],"id":1},
{"op":"assumptions","depth":30,"daylight":0.5}]`. Build on this with valid
attachments and explicit power/temperature assumptions. Submit the same edit
with `apply:true`, `game` and the latest `expected_revision` only when authorized.
A biome-specific design is a local plan, not a claim of collision-free placement
at a live game-world site. An authorized map marker can record a chosen site.

Requests are bounded to 1 MiB. Tool responses are bounded; reduce `limit` or use
record pagination when necessary. Base edit transactions support up to 100
operations and 2,000 total components, with a bounded validation budget. Read the
base state for the exact IDs and plan schema. Captures time out if the renderer
does not produce a frame; wait for `atlas_base_view.render_ready` and check model
errors when inspecting a newly loaded design. Map imports can require a reload;
status reports this and out-of-date map queries are rejected.

The local IPC credential is created privately and removed on normal shutdown.
Use a private user-owned `ATLAS_HOME`; it is shared only with trusted MCP client
processes running as that user. Atlas does not expose a public/LAN HTTP server.
Disabling local AI control stops the endpoint. Write access cannot be enabled
by MCP itself. Windows verification of this new interface is pending user
confirmation; macOS has been exercised through the official MCP client SDK.

## Complete resource reports

Use these read-only tools instead of summing the first page of location search:

- `atlas_resource_inventory`: full fixed/spawn scan by region, layer, depth,
  category and optional resource query. Entity populations and material yields
  are separate rows. Categories include minerals, flora, fauna, food and eggs.
- `atlas_resource_catalog`: recovered acquisition, drop/deposit, harvesting,
  growing/renewable and equipment evidence. Missing quantities stay unknown.
- `atlas_resource_rank`: per-material expected known units (`metric:"quantity"`)
  or density per projected km² (`metric:"density"`), or region material diversity
  (`metric:"diversity"`). Lower attack-capable fauna
  density alternatives include the evidence and limitations of that comparison.
- `atlas_site_compare`: up to eight `{name,position:[x,y,z]}` sites and a `radius`
  in metres, using a 3D sphere. Returns separate site summaries and resource rows.

These start an asynchronous, cached snapshot and return a `report_id`. Poll
`atlas_report_get {report_id,offset:0,limit:100}` until `status:"ready"`; follow
`next_offset` until null. `record_type` can select entity, material, site or rank
rows. Filtering pages never changes the full-scan calculation. `atlas_reports`
lists retained snapshots; only the latest four are kept. A game/dataset change
invalidates old reports. MCP resource pages use `atlas://reports/{report_id}/0`.
With **Allow Changes**, `atlas_report_export {game,report_id,format:"json"}` (or
`csv`) writes a complete report to Atlas's private `mcp-reports` directory.
No arbitrary destination path is accepted. CSV includes nested evidence as JSON
cells; JSON preserves the complete report and its metadata.

Location queries now return `next_cursor`, `total`, `returned`, `truncated` and a
`dataset_revision`. Repeat the identical query with that cursor for the next page.
Ties use stable record IDs. `atlas_spawn_rules {slot_index}` exposes ALL eligible
competitors, even when the original resource search selected just one of them.
The chance is normalized with all competitors, including an empty outcome:

`p = (weight / density) / max(1, sum(all compatible weights / density))`

`expected_entities = p * spawn_group_count`

Thus `expected_count` is not necessarily a percentage or at most one. Expected
material yield multiplies expected entities by the recovered per-entity yield.
Fixed placements and direct pickups are counted separately. Unknown deposit or
harvest yields do not become zero or an assumed one-item pickup. Population is
not the same thing as renewable harvest production over time.

`atlas_biomes` includes layers, layer region IDs and authored spawn-biome names.
`atlas_region_at {position:[x,y,z]}` exposes the surface biome, selected layer,
region attribution and sampled terrain height. Location and inventory queries
prefer authored spawn habitats matched against the selected layer's imported
region names. Fixed placements and unmatched habitats fall back to the region
raster; locations retain the raster label separately as `raster_biome`. These
are static authored/raster evidence, not exact volumetric biome membership;
unresolved points remain labeled as such. A missing region is not evidence that
a resource is absent. Safety comparisons use static attack-damage evidence, not
a promise that every attack-capable creature is hostile or that a route is safe.

New imports retain drilling requirements, serialized deposit chances and the
basis of whole-deposit yields, including prefabs with no TechType. Non-guaranteed
deposit chances are not converted to a midpoint estimate. Crop growth follows
authored seed/plant identities. Fruit capacity is separate from per-event yield:
newly grown fruit plants can refill one fruit per interval rather than producing
their entire capacity at each harvest. Reimport Food/Water and Resource Renewal to
upgrade older crop imports; their Also Required data is reimported automatically.

`atlas_companion {game,view:"sites"}` opens Base Locations and reads its saved
sites/radius. Other views include food, garden, resources, fuel and blueprints;
the result includes current farm state and extracted Food/Water and Resource Renewal data.
`atlas_base_options {parent_id}` returns world-space sockets, connected/occupied
wall slots and currently eligible attachments with the plan revision. These
queries do not modify saved designs.

For salvage and similar conversions, opt into `include_conversions:true` on an
inventory/rank/site request. Only recovered single-input raw-material recipes
are included, with recipe provenance in the source breakdown. Converted outputs
are not additional wild objects: do not add their input and output rows together.
The acquisition catalog also lists active crafting recipes and their ingredients.

Food/Water and Garden scenarios can be queried without editing the UI plan:
`atlas_companion {game:"subnautica",hours:8,crops:{Melon:4}}`.
Use the exact TechTypes returned by that tool; the example crop may differ by
game/import. Optional `packed` quantities use the GUI's meal decay helper. The
result distinguishes current farm state, hypothetical scenario and known/unknown
harvest or nutrition values. Existing GUI site comparisons are included with
running/error state when available.

## Parked queue

Regular user-experience work comes first. The MCP queue is parked, in this
order, until it is picked up again:

1. Live save-file awareness.
2. 3D pathfinding and route planning.
3. Map, camera and marker control.
4. World-anchored base placement and auto-layout.
5. Richer querying, event timeline and streaming.
6. Headless MCP.

Multi-game queries are cut; the existing `atlas_switch_game` tool stays. A
network-reachable MCP mode was dropped as too risky: MCP stays local, attached
to the running window.
