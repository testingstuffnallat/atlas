//! One typed command boundary for the live UI and MCP clients. No shell/file APIs.
use super::*;
use crate::app::AppScreen;
use std::collections::BTreeMap;
fn text() -> Value {
    json!({"type":"string","maxLength":1024})
}
fn boolean() -> Value {
    json!({"type":"boolean"})
}
fn integer(min: u64, max: u64) -> Value {
    json!({"type":"integer","minimum":min,"maximum":max})
}
fn number(min: f64, max: f64) -> Value {
    json!({"type":"number","minimum":min,"maximum":max})
}
fn position() -> Value {
    json!({"type":"array","items":number(-100000.,100000.),"minItems":3,"maxItems":3})
}
fn game() -> Value {
    json!({"type":"string","enum":["subnautica","below-zero"]})
}
fn object() -> Value {
    json!({"type":"object"})
}
fn quantities() -> Value {
    json!({"type":"object","maxProperties":100,"additionalProperties":integer(1,100000)})
}
fn tool(
    name: &str,
    description: &str,
    props: Value,
    required: &[&str],
    read: bool,
    destructive: bool,
) -> Value {
    json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":props,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":read,"destructiveHint":destructive,"idempotentHint":read,"openWorldHint":false}})
}
fn report_scope() -> Value {
    json!({"biome":text(),"layer":integer(0,16),"query":text(),"category":{"type":"string","enum":["all","mineral","flora","fauna","food","eggs","other"]},"min_depth":number(0.,10000.),"max_depth":number(0.,10000.),"include_fixed":boolean(),"include_slots":boolean(),"include_conversions":boolean()})
}
pub fn definitions() -> Vec<Value> {
    let scope = report_scope();
    let mut rank_scope = scope.clone();
    rank_scope["metric"] = json!({"type":"string","enum":["quantity","density","diversity"]});
    let mut sites = scope.clone();
    sites["sites"] = json!({"type":"array","minItems":1,"maxItems":8,"items":{"type":"object","properties":{"name":text(),"position":position()},"required":["position"],"additionalProperties":false}});
    sites["radius"] = number(1., 10000.);
    vec![
        tool(
            "atlas_resource_inventory",
            "Start a complete asynchronous biome and layer resource count. Sums all placed objects and expected spawn-slot contents before pagination, including entity populations and known pickup, outcrop and drillable yields. Poll atlas_report_get.",
            scope.clone(),
            &[],
            true,
            false,
        ),
        tool(
            "atlas_resource_catalog",
            "Start an acquisition catalog report including direct pickups, harvest metadata, recovered yields, unknown quantities and renewable evidence. Poll atlas_report_get.",
            scope.clone(),
            &[],
            true,
            false,
        ),
        tool(
            "atlas_resource_rank",
            "Start per-material biome abundance rankings by known expected collectible units. Unknown yields remain explicit; this is not a safety ranking. Poll atlas_report_get.",
            rank_scope,
            &[],
            true,
            false,
        ),
        tool(
            "atlas_site_compare",
            "Compare up to eight XYZ sites within a true 3D radius, returning expected resources, fauna, thermal/wreck proximity and environmental estimates without editing saved sites. Poll atlas_report_get.",
            sites,
            &["sites"],
            true,
            false,
        ),
        tool(
            "atlas_reports",
            "List retained report snapshots and their status.",
            json!({}),
            &[],
            true,
            false,
        ),
        tool(
            "atlas_report_get",
            "Poll/read a resource report. Results are snapshot-stable, paginated, and rejected after a game/dataset change. Only four reports retained.",
            json!({"report_id":text(),"offset":integer(0,10000000),"limit":integer(1,100),"record_type":{"type":"string","enum":["entity","material","rank","site","catalog"]}}),
            &["report_id"],
            true,
            false,
        ),
        tool(
            "atlas_report_export",
            "Export a completed report as JSON or CSV into Atlas's private mcp-reports folder. No arbitrary file paths. Requires Allow changes.",
            json!({"game":game(),"report_id":text(),"format":{"type":"string","enum":["json","csv"]}}),
            &["game", "report_id"],
            false,
            false,
        ),
        tool(
            "atlas_region_at",
            "Inspect layer-aware region evidence at XYZ, including surface biome, nearest terrain and authored spawn-biome evidence. Approximation, not a live volumetric probe.",
            json!({"position":position(),"layer":integer(0,16),"slot_biome":integer(0,1000000)}),
            &["position"],
            true,
            false,
        ),
        tool(
            "atlas_spawn_rules",
            "Inspect a spawn slot and all possible contents, relative weights, allowed types, density, empty outcome, group size, selection probabilities and expected entity counts. slot_index comes from atlas_find_locations.",
            json!({"slot_index":integer(0,100000000),"offset":integer(0,1000000),"limit":integer(1,100)}),
            &["slot_index"],
            true,
            false,
        ),
        tool(
            "atlas_companion",
            "Read saved companion planning state and calculated food/garden output, or navigate a Tools subview. Does not edit plans.",
            json!({"game":game(),"view":{"type":"string","enum":["food","garden","completion","sites","timeline","resources","save-bases","sharing","blueprints","fuel"]},"hours":number(0.,10000.),"crops":quantities(),"packed":quantities()}),
            &["game"],
            true,
            false,
        ),
        tool(
            "atlas_base_options",
            "Read a room's attachment points, blocked and free wall slots and eligible attachments, with current plan revision. No edits.",
            json!({"parent_id":integer(1,u64::MAX)}),
            &["parent_id"],
            true,
            false,
        ),
        tool(
            "atlas_status",
            "Inspect the existing window, active game, errors, imports, writable capability and current data. Start here.",
            json!({}),
            &[],
            true,
            false,
        ),
        tool(
            "atlas_switch_game",
            "Switch the existing window in place. Background imports keep running; rejects a switch while exports, map loads or data deletions are active.",
            json!({"game":game()}),
            &["game"],
            false,
            false,
        ),
        tool(
            "atlas_open_screen",
            "Navigate the real Atlas window. entry selects an encyclopedia/event ID. This does not invent or modify game data.",
            json!({"game":game(),"screen":{"type":"string","enum":["map","map3d","encyclopedia","crafting","base","tools","events","saves","game-data","settings"]},"entry":text()}),
            &["game", "screen"],
            false,
            false,
        ),
        tool(
            "atlas_datasets",
            "List imported reference datasets and availability.",
            json!({}),
            &[],
            true,
            false,
        ),
        tool(
            "atlas_search",
            "Search imported game evidence, with dataset and record provenance. Missing datasets are not fabricated.",
            json!({"query":text(),"dataset":text(),"limit":integer(1,100)}),
            &["query"],
            true,
            false,
        ),
        tool(
            "atlas_data",
            "Read source-qualified records from a known imported dataset. Paginate with offset; record selects an exact record path returned by search.",
            json!({"dataset":text(),"query":text(),"record":text(),"offset":integer(0,100000),"limit":integer(1,100)}),
            &["dataset"],
            true,
            false,
        ),
        tool(
            "atlas_resource_sources",
            "Find recovered outcrop/deposit yields and active crafting recipes that produce a material. Uses the same expected-yield logic as map/site planning. Locate the returned source TechTypes or prefab IDs with atlas_find_locations; missing rates stay unknown.",
            json!({"query":text(),"limit":integer(1,100)}),
            &["query"],
            true,
            false,
        ),
        tool(
            "atlas_find_locations",
            "Find placed resource objects and possible spawn slots, optionally by biome and nearest world XYZ. Spawn slots are not guaranteed live resources.",
            json!({"query":text(),"biome":text(),"near":position(),"include_slots":boolean(),"limit":integer(1,100),"cursor":text(),"layer":integer(0,16),"min_depth":number(0.,10000.),"max_depth":number(0.,10000.)}),
            &["query"],
            true,
            false,
        ),
        tool(
            "atlas_biomes",
            "List biome names, sampled map positions and semantic layers from the active imported map.",
            json!({"query":text()}),
            &[],
            true,
            false,
        ),
        tool(
            "atlas_temperature",
            "Calculate imported water temperature from biome, depth and time of day. Not a live local temperature reading.",
            json!({"biome":text(),"depth":number(0.,10000.),"time":number(0.,1.)}),
            &["biome", "depth", "time"],
            true,
            false,
        ),
        tool(
            "atlas_crafting_plan",
            "Calculate batch-aware recipe trees and raw materials, allocating inventory and surplus across all selected recipes.",
            json!({"items":quantities(),"inventory":quantities()}),
            &["items"],
            true,
            false,
        ),
        tool(
            "atlas_crafting_set",
            "Set the visible crafting selection using exact recipe IDs. Requires Allow changes.",
            json!({"game":game(),"items":quantities()}),
            &["game", "items"],
            false,
            true,
        ),
        tool(
            "atlas_map_view",
            "Focus the live 2D map at world XYZ; choose layer (0 land/surface to 5, deepest) and resource filter. Does not add a marker or change game files.",
            json!({"game":game(),"position":position(),"layer":integer(0,5),"query":text(),"zoom":number(0.05,200.)}),
            &["game"],
            false,
            false,
        ),
        tool(
            "atlas_markers",
            "Read user-created map markers and their revision.",
            json!({}),
            &[],
            true,
            false,
        ),
        tool(
            "atlas_marker_add",
            "Add a named world XYZ marker. Requires Allow changes and current marker revision.",
            json!({"game":game(),"name":text(),"position":position(),"expected_revision":text()}),
            &["game", "name", "position", "expected_revision"],
            false,
            false,
        ),
        tool(
            "atlas_marker_remove",
            "Remove a marker by index only if the marker revision still matches. Requires Allow changes.",
            json!({"game":game(),"index":integer(0,100000),"expected_revision":text()}),
            &["game", "index", "expected_revision"],
            false,
            true,
        ),
        tool(
            "atlas_base_catalog",
            "Read imported buildable pieces, connection slots, recipes, power and placement rules. Paginate for large catalogues.",
            json!({"query":text(),"offset":integer(0,2000),"limit":integer(1,100)}),
            &[],
            true,
            false,
        ),
        tool(
            "atlas_base_state",
            "Read the live base plan, revision, power/integrity estimates and operating assumptions.",
            json!({}),
            &[],
            true,
            false,
        ),
        tool(
            "atlas_base_apply",
            "Preview or replace the live base design atomically using imported rules. Default apply=false returns validation and cost estimates. Applying requires Allow changes plus expected_revision. Positions are local metres; depth is the datum below sea level. Read atlas_base_state for the exact plan schema.",
            json!({"game":game(),"plan":object(),"apply":boolean(),"expected_revision":text()}),
            &["game", "plan"],
            false,
            true,
        ),
        tool(
            "atlas_base_edit",
            "Preview/apply an atomic batch of place, attach, update, remove, assumptions or name operations. place needs tech/position; attach needs tech/parent_id; update/remove need id. IDs can be supplied or allocated. Calls the same validation, undo and cost engines as whole-plan edits.",
            json!({"game":game(),"operations":{"type":"array","items":object(),"minItems":1,"maxItems":100},"apply":boolean(),"expected_revision":text()}),
            &["game", "operations"],
            false,
            true,
        ),
        tool(
            "atlas_base_library",
            "List user-saved base designs. Use the returned filename with atlas_base_load.",
            json!({}),
            &[],
            true,
            false,
        ),
        tool(
            "atlas_base_load",
            "Preview or load a user-saved design using its filename from atlas_base_library. Applying replaces the current plan and requires Allow changes and expected_revision. No arbitrary filesystem paths.",
            json!({"game":game(),"file":text(),"apply":boolean(),"expected_revision":text()}),
            &["game", "file"],
            false,
            true,
        ),
        tool(
            "atlas_base_save",
            "Save the current base design under a new safe name without overwriting existing saves. Requires Allow changes.",
            json!({"game":game(),"name":text(),"expected_revision":text()}),
            &["game", "name", "expected_revision"],
            false,
            false,
        ),
        tool(
            "atlas_base_history",
            "Undo/redo a base edit with the same history used by the UI. Requires Allow changes and a current revision.",
            json!({"game":game(),"direction":{"type":"string","enum":["undo","redo"]},"expected_revision":text()}),
            &["game", "direction", "expected_revision"],
            false,
            true,
        ),
        tool(
            "atlas_base_view",
            "Inspect or set the planner camera, textures and transparency; fit=true frames the current base for visual QA.",
            json!({"game":game(),"fit":boolean(),"target":position(),"distance":number(1.,100000.),"yaw":number(-100.,100.),"pitch":number(-1.5,1.5),"first_person":boolean(),"textures":boolean(),"transparency":boolean()}),
            &["game"],
            false,
            false,
        ),
        tool(
            "atlas_import_start",
            "Start an existing Atlas import operation. Requires Allow changes; rejects concurrent imports/exports. game_path optionally selects the installed game, read-only. Data/tools are written only to Atlas's configured directories.",
            json!({"game":game(),"section":text(),"game_path":text()}),
            &["game", "section"],
            false,
            false,
        ),
        tool(
            "atlas_import_cancel",
            "Request cancellation of Atlas imports. Does not delete imported data. Requires Allow changes.",
            json!({"game":game()}),
            &["game"],
            false,
            false,
        ),
        tool(
            "atlas_settings",
            "Inspect display settings, or update bounded display values with Allow changes. AI access permissions cannot be changed through MCP.",
            json!({"game":game(),"text_size":number(14.,26.),"marker_scale":number(0.5,3.)}),
            &["game"],
            false,
            false,
        ),
        tool(
            "atlas_audio",
            "Play an imported event track by event ID and index, or stop playback. Never accepts arbitrary audio paths.",
            json!({"game":game(),"event":text(),"track":integer(0,1000),"stop":boolean()}),
            &["game"],
            false,
            false,
        ),
        tool(
            "atlas_capture",
            "Request a renderer snapshot of the Atlas window. Returns a ticket; no desktop-wide capture.",
            json!({}),
            &[],
            true,
            false,
        ),
        tool(
            "atlas_capture_result",
            "Read a capture ticket. Ready captures return a bounded PNG image. Only the latest four completed images are retained.",
            json!({"ticket":integer(1,u64::MAX)}),
            &["ticket"],
            true,
            false,
        ),
    ]
}
fn validate(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let valid = match schema["type"].as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("integer") => value.is_u64() || value.is_i64(),
        Some("number") => value.as_f64().is_some_and(f64::is_finite),
        _ => true,
    };
    if !valid {
        return Err(format!("Invalid type for {path}"));
    }
    if let Some(choices) = schema["enum"].as_array()
        && !choices.contains(value)
    {
        return Err(format!("Unsupported value for {path}"));
    }
    if let Some(n) = value.as_f64()
        && (schema["minimum"].as_f64().is_some_and(|min| n < min)
            || schema["maximum"].as_f64().is_some_and(|max| n > max))
    {
        return Err(format!("Out of range: {path}"));
    }
    if let Some(s) = value.as_str()
        && schema["maxLength"]
            .as_u64()
            .is_some_and(|n| s.len() > n as usize)
    {
        return Err(format!("String too long: {path}"));
    }
    if let Some(o) = value.as_object() {
        if let Some(required) = schema["required"].as_array() {
            for k in required.iter().filter_map(Value::as_str) {
                if !o.contains_key(k) {
                    return Err(format!("Missing {path}.{k}"));
                }
            }
        }
        if schema["maxProperties"]
            .as_u64()
            .is_some_and(|n| o.len() > n as usize)
        {
            return Err(format!("Too many entries: {path}"));
        }
        for (k, v) in o {
            if let Some(s) = schema["properties"].get(k) {
                validate(s, v, &format!("{path}.{k}"))?
            } else if schema["additionalProperties"] == false {
                return Err(format!("Unknown argument: {k}"));
            } else if schema["additionalProperties"].is_object() {
                validate(&schema["additionalProperties"], v, &format!("{path}.{k}"))?
            }
        }
    }
    if let Some(a) = value.as_array() {
        if schema["minItems"]
            .as_u64()
            .is_some_and(|n| a.len() < (n as usize))
            || schema["maxItems"]
                .as_u64()
                .is_some_and(|n| a.len() > (n as usize))
        {
            return Err(format!("Invalid array length: {path}"));
        }
        for v in a {
            validate(&schema["items"], v, path)?
        }
    }
    Ok(())
}
fn requires_write(name: &str, args: &Value) -> bool {
    matches!(
        name,
        "atlas_report_export"
            | "atlas_crafting_set"
            | "atlas_marker_add"
            | "atlas_marker_remove"
            | "atlas_base_save"
            | "atlas_base_history"
            | "atlas_import_start"
            | "atlas_import_cancel"
    ) || matches!(
        name,
        "atlas_base_apply" | "atlas_base_edit" | "atlas_base_load"
    ) && args["apply"].as_bool() == Some(true)
        || name == "atlas_settings"
            && (args.get("text_size").is_some() || args.get("marker_scale").is_some())
}
fn check_access(config: Config, busy: bool, name: &str, args: &Value) -> Result<(), String> {
    if !config.enabled {
        return Err("MCP is disabled".into());
    }
    if requires_write(name, args) {
        if !config.allow_changes {
            return Err(
                "Read-only MCP: enable Allow changes in Atlas Settings to use this operation"
                    .into(),
            );
        }
        expected_game(args)?;
        if name != "atlas_import_cancel" && busy {
            return Err("Wait for active imports/exports before changing user data".into());
        }
    }
    Ok(())
}
fn revision(value: &impl Serialize) -> String {
    let mut h = 0xcbf29ce484222325u64;
    for b in serde_json::to_vec(value).unwrap_or_default() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3)
    }
    format!("{h:016x}")
}
fn screen_id(screen: AppScreen) -> &'static str {
    match screen {
        AppScreen::Map => "map",
        AppScreen::Map3d => "map3d",
        AppScreen::Encyclopedia => "encyclopedia",
        AppScreen::Crafting => "crafting",
        AppScreen::BasePlanning => "base",
        AppScreen::PlanningTools => "tools",
        AppScreen::Events => "events",
        AppScreen::Saves => "saves",
        AppScreen::ImportData => "game-data",
        AppScreen::Settings => "settings",
    }
}
/// Validate an `atlas_map_view` layer argument before anything mutates.
///
/// The schema already bounds layer to 0–5, but the handler must not trust
/// that: it used to assign `atlas.layer` unchecked, so an out-of-range
/// value panicked the next frame at `maps[layer.index()]`, and even a valid layer
/// was overwritten because `biome_step` was left unchanged. Returns the
/// resolved biome layer (0, land, resolves to the surface layer).
fn map_view_layer(args: &Value) -> Result<Option<atlas_core::MapLayer>, String> {
    let Some(value) = args.get("layer") else {
        return Ok(None);
    };
    value
        .as_u64()
        .and_then(|layer| usize::try_from(layer).ok())
        .and_then(crate::map_screen::resolve_biome_layer)
        .map(Some)
        .ok_or_else(|| {
            "layer must be an integer from 0 (land, shown on the surface layer) to 5".to_string()
        })
}
fn markers(app: &DistributionApp) -> Result<Value, String> {
    let a = app.atlas.as_ref().ok_or("Load a map first")?;
    Ok(
        json!({"revision":revision(&a.pins),"markers":a.pins.iter().enumerate().map(|(index,p)|json!({"index":index,"name":p.name,"position_xyz":[p.position[0],p.height,p.position[1]]})).collect::<Vec<_>>()}),
    )
}
pub fn dispatch(
    app: &mut DistributionApp,
    ctx: &egui::Context,
    gl: Option<&eframe::glow::Context>,
    name: &str,
    args: Value,
    captures: &mut super::capture::Captures,
    reports: &mut super::reports::Reports,
) -> Result<Value, String> {
    if !app.ai_control.enabled {
        return Err("MCP is disabled in Settings".into());
    }
    let spec = definitions()
        .into_iter()
        .find(|t| t["name"] == name)
        .ok_or_else(|| format!("Unknown Atlas tool: {name}"))?;
    validate(&spec["inputSchema"], &args, "arguments")?;
    check_access(app.ai_control, app.mutation_busy(), name, &args)?;
    let result = execute(app, ctx, gl, name, &args, captures, reports)?;
    if serde_json::to_vec(&result)
        .map_err(|e| e.to_string())?
        .len()
        > 900000
    {
        return Err("Result exceeds the bounded MCP response size. Reduce limit or request a specific record.".into());
    }
    ctx.request_repaint();
    Ok(result)
}
fn execute(
    app: &mut DistributionApp,
    ctx: &egui::Context,
    gl: Option<&eframe::glow::Context>,
    name: &str,
    args: &Value,
    captures: &mut super::capture::Captures,
    reports: &mut super::reports::Reports,
) -> Result<Value, String> {
    match name {
        "atlas_resource_inventory" => reports.start(app, ctx, "inventory", args),
        "atlas_resource_catalog" => reports.start(app, ctx, "catalog", args),
        "atlas_resource_rank" => reports.start(app, ctx, "rank", args),
        "atlas_site_compare" => reports.start(app, ctx, "sites", args),
        "atlas_report_get" => reports.get(app, args),
        "atlas_reports" => Ok(reports.list()),
        "atlas_report_export" => reports.export(app, args),
        "atlas_region_at" => super::reports::region_at(app, args),
        "atlas_spawn_rules" => super::reports::spawn_rules(app, args),
        "atlas_companion" => {
            expected_game(args)?;
            let value = app.companion.mcp_state(args, &storage::data_dir())?;
            if args.get("view").is_some() {
                app.show_setup_screen = false;
                app.screen = AppScreen::PlanningTools;
            }
            Ok(value)
        }
        "atlas_base_options" => app.base_planner.mcp_options(
            args["parent_id"]
                .as_u64()
                .ok_or("parent_id must be an integer")?,
        ),
        "atlas_status" => Ok(
            json!({"application":"Atlas","version":env!("CARGO_PKG_VERSION"),"pid":std::process::id(),"game":game_profile::active().id(),"screen":screen_id(app.screen),"data_directory":storage::data_dir(),"map_loaded":app.atlas.is_some(),"map_reload_required":app.map_restart,"busy":app.mutation_busy(),"ai_control":{"enabled":app.ai_control.enabled,"allow_changes":app.ai_control.allow_changes},"map_error":app.map_error,"profile_error":app.profile_error,"imports":std::iter::once(&app.setup_screen).chain(app.background_imports.iter()).map(|s|s.mcp_status()).collect::<Vec<_>>(),"deferred_features":game_profile::capabilities().deferred_features()}),
        ),
        "atlas_switch_game" => {
            if app.switching_busy() {
                return Err("Wait for exports or map loading before switching games".into());
            }
            let game: game_profile::Game =
                serde_json::from_value(args["game"].clone()).map_err(|e| e.to_string())?;
            app.switch_game(ctx, game, gl);
            if game_profile::active() != game {
                return Err(app.map_error.clone().unwrap_or("Switch failed".into()));
            }
            execute(app, ctx, gl, "atlas_status", &json!({}), captures, reports)
        }
        "atlas_open_screen" => {
            expected_game(args)?;
            let screen = string(args, "screen")?;
            let capabilities = game_profile::capabilities();
            if (screen == "saves" && !capabilities.save_files)
                || (screen == "map3d" && !capabilities.map_3d)
            {
                return Err(format!(
                    "That screen is deferred for {}",
                    game_profile::active().label()
                ));
            }
            if screen == "map3d" && !app.unfinished.map_3d {
                return Err("Enable the experimental 3D Map in Atlas Settings first".into());
            }
            let screen = match screen {
                "map" => AppScreen::Map,
                "map3d" => AppScreen::Map3d,
                "encyclopedia" => AppScreen::Encyclopedia,
                "crafting" => AppScreen::Crafting,
                "base" => AppScreen::BasePlanning,
                "tools" => AppScreen::PlanningTools,
                "events" => AppScreen::Events,
                "saves" => AppScreen::Saves,
                "game-data" => AppScreen::ImportData,
                "settings" => AppScreen::Settings,
                _ => return Err("Unknown screen".into()),
            };
            app.encyclopedia.stop_audio();
            app.events.stop_audio();
            app.show_setup_screen = false;
            app.screen = screen;
            if let Some(id) = args["entry"].as_str() {
                let selected = match screen {
                    AppScreen::Encyclopedia => app.encyclopedia.select_entry(id),
                    AppScreen::Events => app.events.select_entry(id),
                    _ => return Err("entry is only supported for encyclopedia/events".into()),
                };
                if !selected {
                    return Err("Entry not found in the imported dataset".into());
                }
            }
            Ok(json!({"screen":screen_id(screen)}))
        }
        "atlas_datasets" => Ok(queries::datasets()),
        "atlas_search" => queries::search(args),
        "atlas_data" => queries::data(args),
        "atlas_resource_sources" => queries::resource_sources(app, args),
        "atlas_find_locations" => queries::locations(app, args),
        "atlas_biomes" => queries::biomes(app, args),
        "atlas_crafting_plan" => queries::crafting(args),
        "atlas_temperature" => queries::temperature(args),
        "atlas_crafting_set" => {
            let selected: BTreeMap<String, u64> =
                serde_json::from_value(args["items"].clone()).map_err(|e| e.to_string())?;
            app.crafting.mcp_select(selected)?;
            app.show_setup_screen = false;
            app.screen = AppScreen::Crafting;
            Ok(json!({"selected":args["items"]}))
        }
        "atlas_map_view" => {
            expected_game(args)?;
            // Reject a bad layer before moving the map, not after.
            let layer = map_view_layer(args)?;
            let atlas = app.atlas.as_mut().ok_or("Load a map first")?;
            if let Some(p) = args.get("position") {
                let p = point(p)?;
                atlas.center = [p[0], p[2]];
                atlas.cave_height = p[1];
            }
            if let Some(layer) = layer {
                // Sets biome_step and leaves small-caves mode too, so the
                // GUI does not overwrite the layer on the next frame.
                atlas.set_biome_layer(layer);
            }
            if let Some(z) = args["zoom"].as_f64() {
                atlas.zoom = z as f32
            }
            if let Some(q) = args["query"].as_str() {
                let q = q.to_lowercase();
                atlas.selected = atlas
                    .meta
                    .types
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| {
                        format!("{} {}", e.tech, atlas_core::display_name(e))
                            .to_lowercase()
                            .contains(&q)
                    })
                    .map(|(i, _)| i)
                    .collect();
                atlas.placed = true;
                atlas.spawn = true;
                atlas.only_current_layer = false;
            }
            atlas.dirty = true;
            app.show_setup_screen = false;
            app.screen = AppScreen::Map;
            Ok(
                json!({"center_xz":atlas.center,"layer":atlas.layer.index(),"layer_name":atlas.meta.layer_name(atlas.layer),"zoom":atlas.zoom}),
            )
        }
        "atlas_markers" => markers(app),
        "atlas_marker_add" | "atlas_marker_remove" => {
            let atlas = app.atlas.as_mut().ok_or("Load a map first")?;
            if args["expected_revision"].as_str() != Some(revision(&atlas.pins).as_str()) {
                return Err("Markers changed: read atlas_markers before editing".into());
            }
            let old = atlas.pins.clone();
            let old_pick = atlas.pick;
            if name == "atlas_marker_add" {
                if atlas.pins.len() >= 10000 {
                    return Err("Marker limit reached".into());
                }
                let p = point(&args["position"])?;
                atlas.pins.push(crate::map_screen::CustomPin {
                    name: string(args, "name")?.into(),
                    position: [p[0], p[2]],
                    height: Some(p[1]),
                    color: crate::map_screen::default_pin_color(),
                });
            } else {
                let index = args["index"].as_u64().ok_or("index must be an integer")? as usize;
                if index >= atlas.pins.len() {
                    return Err("Unknown marker index".into());
                }
                atlas.remove_pin(index);
            }
            if let Err(e) = crate::persistence::write_json(
                &game_profile::state_dir().join("markers.json"),
                &atlas.pins,
            ) {
                atlas.pins = old;
                atlas.pick = old_pick;
                return Err(e);
            }
            markers(app)
        }
        "atlas_base_catalog" => {
            app.base_planner.ensure_loaded();
            Ok(app.base_planner.mcp_catalog(
                args["query"].as_str().unwrap_or(""),
                args["offset"].as_u64().unwrap_or(0) as usize,
                limit(args),
            ))
        }
        "atlas_base_state" => {
            app.base_planner.ensure_loaded();
            Ok(app.base_planner.mcp_state())
        }
        "atlas_base_apply" => {
            app.base_planner.ensure_loaded();
            expected_game(args)?;
            let apply = args["apply"].as_bool().unwrap_or(false);
            let result = app.base_planner.mcp_apply(
                &args["plan"],
                apply,
                args["expected_revision"].as_str(),
            )?;
            if apply {
                app.show_setup_screen = false;
                app.screen = AppScreen::BasePlanning;
            }
            Ok(result)
        }
        "atlas_base_edit" => {
            app.base_planner.ensure_loaded();
            expected_game(args)?;
            let apply = args["apply"].as_bool().unwrap_or(false);
            let result = app.base_planner.mcp_edit(
                args["operations"]
                    .as_array()
                    .ok_or("operations must be an array")?,
                apply,
                args["expected_revision"].as_str(),
            )?;
            if apply {
                app.show_setup_screen = false;
                app.screen = AppScreen::BasePlanning;
            }
            Ok(result)
        }
        "atlas_base_library" => {
            app.base_planner.ensure_loaded();
            Ok(app.base_planner.mcp_library())
        }
        "atlas_base_load" => {
            app.base_planner.ensure_loaded();
            expected_game(args)?;
            let apply = args["apply"].as_bool().unwrap_or(false);
            let result = app.base_planner.mcp_load(
                string(args, "file")?,
                apply,
                args["expected_revision"].as_str(),
            )?;
            if apply {
                app.show_setup_screen = false;
                app.screen = AppScreen::BasePlanning;
            }
            Ok(result)
        }
        "atlas_base_save" => {
            app.base_planner.ensure_loaded();
            if args["expected_revision"] != app.base_planner.mcp_state()["revision"] {
                return Err("Base changed; read atlas_base_state before saving".into());
            }
            app.base_planner.mcp_save(string(args, "name")?)
        }
        "atlas_base_history" => {
            app.base_planner.ensure_loaded();
            app.base_planner.mcp_history(
                args["direction"] == "redo",
                string(args, "expected_revision")?,
            )
        }
        "atlas_base_view" => {
            app.base_planner.ensure_loaded();
            expected_game(args)?;
            let result = app.base_planner.mcp_view(args)?;
            app.show_setup_screen = false;
            app.screen = AppScreen::BasePlanning;
            Ok(result)
        }
        "atlas_import_start" => {
            let section = string(args, "section")?;
            if !crate::data_manager::setup_parts(crate::game_profile::active())
                .iter()
                .any(|p| p.key == section)
                && crate::import_registry::checkbox(section).is_none()
                && !matches!(section, "map" | "all")
            {
                return Err("Unsupported import section for this game".into());
            }
            let mut setup = crate::setup::Setup::section_import(section.into());
            setup.mcp_configure(args["game_path"].as_str())?;
            if !setup.start_saved(ctx) {
                return Err(format!("Cannot start import: {}", setup.mcp_status()));
            }
            let status = setup.mcp_status();
            app.open_setup_screen(setup);
            Ok(status)
        }
        "atlas_import_cancel" => {
            app.setup_screen.cancel();
            for job in &app.background_imports {
                job.cancel()
            }
            Ok(json!({"cancellation_requested":true}))
        }
        "atlas_settings" => {
            expected_game(args)?;
            if let Some(n) = args["text_size"].as_f64() {
                app.text_size = n as f32;
                crate::app::apply_atlas_theme(ctx, app.text_size)
            }
            if let Some(n) = args["marker_scale"].as_f64() {
                app.marker_scale = n as f32
            }
            if args.get("text_size").is_some() || args.get("marker_scale").is_some() {
                app.save_preferences();
            }
            Ok(json!({"text_size":app.text_size,"marker_scale":app.marker_scale}))
        }
        "atlas_audio" => {
            expected_game(args)?;
            if args["stop"].as_bool() == Some(true) {
                app.encyclopedia.stop_audio();
                app.events.stop_audio();
            } else {
                app.events.mcp_audio(
                    Some(string(args, "event")?),
                    args["track"].as_u64().unwrap_or(0) as usize,
                )?;
            }
            Ok(json!({"playing":args["stop"]!=true}))
        }
        "atlas_capture" => captures.request(ctx),
        "atlas_capture_result" => {
            captures.result(args["ticket"].as_u64().ok_or("ticket must be an integer")?)
        }
        _ => Err(format!("Unknown operation: {name}")),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn argument_schemas_reject_unknowns_bad_types_and_ranges() {
        let tools = definitions();
        let spec = tools
            .iter()
            .find(|t| t["name"] == "atlas_map_view")
            .unwrap();
        assert!(
            validate(
                &spec["inputSchema"],
                &json!({"game":"subnautica","position":[1,2,3]}),
                "args"
            )
            .is_ok()
        );
        for bad in [
            json!({"game":"subnautica","position":[1,2]}),
            json!({"game":"subnautica","layer":6}),
            json!({"game":"other"}),
            json!({"game":"subnautica","shell":"rm"}),
        ] {
            assert!(validate(&spec["inputSchema"], &bad, "args").is_err())
        }
        assert!(!requires_write("atlas_base_apply", &json!({"apply":false})));
        assert!(requires_write("atlas_base_apply", &json!({"apply":true})));
    }
    #[test]
    fn map_view_layer_is_validated_and_resolved() {
        assert_eq!(map_view_layer(&json!({})).unwrap(), None);
        // Land resolves to the surface layer that includes it; the
        // handler reports the resolved layer back to the caller.
        assert_eq!(
            map_view_layer(&json!({"layer": 0})).unwrap(),
            Some(atlas_core::MapLayer::Surface)
        );
        for layer in atlas_core::MapLayer::BIOME {
            assert_eq!(
                map_view_layer(&json!({"layer": layer.index()})).unwrap(),
                Some(layer)
            );
        }
        // Slice/cave modes, out-of-range and non-integer layers are
        // rejected here, never assigned to atlas.layer to panic the GUI
        // at maps[layer.index()] on the next frame.
        for bad in [
            json!({"layer": 6}),
            json!({"layer": 7}),
            json!({"layer": 99}),
            json!({"layer": -1}),
            json!({"layer": 1.5}),
            json!({"layer": "3"}),
            json!({"layer": null}),
        ] {
            assert!(map_view_layer(&bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn tool_names_are_unique_and_mutations_have_game_guards() {
        let tools = definitions();
        let names: std::collections::BTreeSet<_> =
            tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names.len(), tools.len());
        for t in tools {
            if requires_write(
                t["name"].as_str().unwrap(),
                &json!({"apply":true,"text_size":18}),
            ) {
                assert!(
                    t["inputSchema"]["required"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("game"))
                )
            }
        }
    }
}

#[cfg(test)]
mod permission_tests {
    use super::*;
    #[test]
    fn explicit_write_permission_game_guards_and_busy_guards_are_enforced() {
        assert!(
            check_access(
                Config {
                    enabled: true,
                    allow_changes: false
                },
                false,
                "atlas_report_export",
                &json!({"game":game_profile::active().id()})
            )
            .unwrap_err()
            .contains("Read-only")
        );
        let args = json!({"game":game_profile::active().id(),"apply":true});
        assert!(check_access(Config::default(), false, "atlas_base_apply", &args).is_err());
        assert!(
            check_access(
                Config {
                    enabled: true,
                    allow_changes: false
                },
                false,
                "atlas_base_apply",
                &args
            )
            .unwrap_err()
            .contains("Read-only")
        );
        assert!(
            check_access(
                Config {
                    enabled: true,
                    allow_changes: false
                },
                false,
                "atlas_base_apply",
                &json!({"apply":false})
            )
            .is_ok()
        );
        let enabled = Config {
            enabled: true,
            allow_changes: true,
        };
        assert!(check_access(enabled, false, "atlas_base_apply", &args).is_ok());
        assert!(check_access(enabled, true, "atlas_base_apply", &args).is_err());
        assert!(check_access(enabled, true, "atlas_import_cancel", &args).is_ok());
        assert!(
            check_access(
                enabled,
                false,
                "atlas_base_apply",
                &json!({"game":"wrong","apply":true})
            )
            .is_err()
        );
    }
}
