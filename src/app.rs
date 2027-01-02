//! Application coordination, navigation, imports and preferences.
use super::*;
use crate::ui_polish::HoverTextOnce as _;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// The selected top-level view. Keep screen state in its owning module when switching tabs.
pub(crate) enum AppScreen {
    BasePlanning,
    PlanningTools,
    Map,
    Map3d,
    Encyclopedia,
    Crafting,
    Events,
    /// The Import Data tab: manage or reimport sections of an
    /// existing dataset. Not the first-import setup screen, which
    /// is the full-panel `setup_screen` overlay (see
    /// `DistributionApp::show_setup_screen`).
    ImportData,
    Saves,
    Settings,
}

fn primary_tabs(
    game: game_profile::Game,
    map_3d: bool,
) -> impl Iterator<Item = (AppScreen, &'static str)> {
    [
        (AppScreen::Map, "Map"),
        (AppScreen::Map3d, "3D Map"),
        (AppScreen::Crafting, "Crafting"),
        (AppScreen::BasePlanning, "Base Planning"),
        (AppScreen::PlanningTools, "Tools"),
        (AppScreen::Encyclopedia, "Encyclopedia"),
        (AppScreen::Events, "Events"),
    ]
    .into_iter()
    .filter(move |(screen, _)| *screen != AppScreen::Map3d || map_3d && game.capabilities().map_3d)
}

/// Failed Import gate for a whole section. Returns Some(true) when
/// the section failed and the user clicked Import, Some(false) when
/// it failed (gate shown, section not presented as available), and
/// None when it may open normally.
fn failed_section_gate(ctx: &egui::Context, feature: &str, title: &str) -> Option<bool> {
    let data = storage::data_dir();
    if !crate::import_failures::any_failed_for_data(
        &data,
        crate::import_failures::gate_keys(feature),
    ) {
        return None;
    }
    let mut import = false;
    egui::CentralPanel::default().show(ctx, |ui| {
        crate::ui_polish::heading(ui, format!("{title} – Failed Import"));
        ui.label("Failed Import – import again to use this section.");
        import = ui.button("Import").clicked();
    });
    Some(import)
}

/// Preferences schema this build writes. Files without the key are the
/// original flat layout (version 0) and migrate by stamping the version
/// on the next save; every key keeps its meaning, so nothing is lost.
pub(crate) const PREFERENCES_SCHEMA_VERSION: u64 = 1;

/// Version of a stored preferences object: `Some(0)` for the legacy
/// unversioned layout, `None` for a version this build cannot interpret
/// (a future schema, or a non-numeric hand edit).
pub(crate) fn preferences_version(stored: &serde_json::Value) -> Option<u64> {
    match stored.get("schema_version") {
        None => Some(0),
        Some(value) => value.as_u64().filter(|v| *v <= PREFERENCES_SCHEMA_VERSION),
    }
}

/// Overlay the preference keys this build owns onto the loaded object,
/// preserving unknown keys (from a newer build, or hand edits) instead of
/// dropping them on every save. Returns `None` when the stored file uses
/// a schema this build does not understand: it must be left untouched
/// rather than rewritten with this build's keys stamped over it.
pub(crate) fn merged_preferences(
    stored: &serde_json::Value,
    known: serde_json::Value,
) -> Option<serde_json::Value> {
    preferences_version(stored)?;
    let mut merged = stored.as_object().cloned().unwrap_or_default();
    // Retired preferences are removed on save rather than preserved
    // as unknown keys. Smooth Edges was removed; exact raster edges
    // are now the only behaviour.
    merged.remove("smooth_edges");
    // Migrated to selected_terrain_grids/selected_terrain_mesh.
    merged.remove("selected_map_profile");
    if let Some(known) = known.as_object() {
        for (key, value) in known {
            merged.insert(key.clone(), value.clone());
        }
    }
    merged.insert(
        "schema_version".into(),
        serde_json::json!(PREFERENCES_SCHEMA_VERSION),
    );
    Some(serde_json::Value::Object(merged))
}

/// Trim Map Edge from stored preferences. Missing or malformed
/// values from older preferences use the default: full imported
/// terrain. An explicit stored choice is preserved exactly.
fn trim_map_edge_preference(preferences: &serde_json::Value) -> bool {
    preferences["trim_map_edge"].as_bool().unwrap_or(false)
}

/// Active Terrain Grid + Terrain Mesh pair. Either side may be
/// None (grids-only, mesh-only, or neither).
pub(crate) type TerrainPair = (Option<String>, Option<String>);

pub(crate) fn terrain_grids_label(id: &str) -> String {
    match crate::map_artifacts::option(id) {
        Some(option) => format!(
            "{} Grid – {}",
            crate::map_artifacts::source_label(option),
            crate::map_artifacts::grid_cell_label(option)
        ),
        None => id.to_owned(),
    }
}

pub(crate) fn terrain_mesh_label(id: &str) -> String {
    match crate::map_artifacts::option(id) {
        Some(option) => format!(
            "{} Mesh – {}",
            crate::map_artifacts::source_label(option),
            crate::map_artifacts::detail_label(option)
        ),
        None => id.to_owned(),
    }
}

fn artifact_source(id: &str) -> Option<&str> {
    crate::map_artifacts::option(id).map(|option| option.source.as_str())
}

fn terrain_grid_detail_metres(id: &str) -> Option<f64> {
    crate::map_artifacts::option(id).map(|option| 4096.0 / option.raster_resolution.max(1) as f64)
}

fn terrain_mesh_detail_metres(id: &str) -> Option<f64> {
    crate::map_artifacts::option(id)
        .map(|option| option.detail_numerator as f64 / option.detail_denominator.max(1) as f64)
}

fn closest_terrain_companion(
    selected: &str,
    selected_detail: f64,
    choices: &[String],
    detail: fn(&str) -> Option<f64>,
) -> Option<String> {
    let source = artifact_source(selected)?;
    choices
        .iter()
        .filter(|id| artifact_source(id) == Some(source))
        .filter_map(|id| detail(id).map(|detail| (id, detail)))
        .min_by(|(_, left), (_, right)| {
            let left_distance = (left / selected_detail).ln().abs();
            let right_distance = (right / selected_detail).ln().abs();
            left_distance
                .total_cmp(&right_distance)
                .then_with(|| left.total_cmp(right))
        })
        .map(|(id, _)| id.clone())
}

/// Apply a Terrain Grid selector choice. Every ready grid is
/// selectable; choosing another source moves an active mesh to the
/// closest ready mesh from that source instead of hiding the grid
/// until the mesh is first set to None. Same-source choices and
/// None leave the mesh exactly as it was.
pub(crate) fn terrain_pair_after_grid_selection(
    current: &TerrainPair,
    selected: Option<String>,
    mesh_choices: &[String],
) -> TerrainPair {
    let mesh = match (&selected, &current.1) {
        (Some(grid), Some(mesh))
            if artifact_source(grid).is_some()
                && artifact_source(grid) != artifact_source(mesh) =>
        {
            terrain_grid_detail_metres(grid).and_then(|detail| {
                closest_terrain_companion(grid, detail, mesh_choices, terrain_mesh_detail_metres)
            })
        }
        _ => current.1.clone(),
    };
    (selected, mesh)
}

/// Apply a Terrain Mesh selector choice, mirroring
/// `terrain_pair_after_grid_selection` for the grid companion.
/// Sub-metre meshes therefore move an other-source grid to the
/// closest ready grid, normally that source's 1 m grid.
pub(crate) fn terrain_pair_after_mesh_selection(
    current: &TerrainPair,
    selected: Option<String>,
    grid_choices: &[String],
) -> TerrainPair {
    let grid = match (&current.0, &selected) {
        (Some(grid), Some(mesh))
            if artifact_source(mesh).is_some()
                && artifact_source(grid) != artifact_source(mesh) =>
        {
            terrain_mesh_detail_metres(mesh).and_then(|detail| {
                closest_terrain_companion(mesh, detail, grid_choices, terrain_grid_detail_metres)
            })
        }
        _ => current.0.clone(),
    };
    (grid, selected)
}

/// Available artifact ids for the active game. Adapter over the
/// map-artifacts API so signature changes land in one place.
pub(crate) fn terrain_choices(data: &std::path::Path) -> (Vec<String>, Vec<String>) {
    terrain_choices_with_statuses(data).0
}

/// Choices plus the verification snapshot they came from, so
/// compose/selection reuse it instead of verifying every
/// artifact again on the UI thread.
pub(crate) fn terrain_choices_with_statuses(
    data: &std::path::Path,
) -> ((Vec<String>, Vec<String>), crate::map_artifacts::Statuses) {
    let statuses = crate::map_artifacts::statuses_for(game_profile::active(), data);
    (crate::map_artifacts::choices_from(&statuses), statuses)
}

/// Drop unavailable sides, Below Zero Mini2 Scanner artifacts, and
/// a mesh whose source differs from the selected grids.
pub(crate) fn validate_terrain_pair(
    pair: TerrainPair,
    grids: &[String],
    meshes: &[String],
    scanner_terrain: bool,
) -> TerrainPair {
    let allowed = |id: &String| {
        artifact_source(id).is_some() && (scanner_terrain || artifact_source(id) != Some("mini2"))
    };
    let grid = pair
        .0
        .filter(|id| grids.contains(id) && crate::map_artifacts::is_grid_id(id) && allowed(id));
    let mesh = pair
        .1
        .filter(|id| meshes.contains(id) && allowed(id))
        .filter(|id| match &grid {
            Some(grid) => artifact_source(id) == artifact_source(grid),
            None => true,
        });
    (grid, mesh)
}

pub(crate) fn default_terrain_pair(
    grids: &[String],
    meshes: &[String],
    scanner_terrain: bool,
) -> TerrainPair {
    let pair = (
        Some(crate::map_artifacts::DEFAULT_GRID_ID.to_owned()),
        Some(crate::map_artifacts::DEFAULT_MESH_ID.to_owned()),
    );
    let pair = validate_terrain_pair(pair, grids, meshes, scanner_terrain);
    if pair.0.is_some() || pair.1.is_some() {
        // Fill a missing side from the same source when possible.
        let grid = pair.0.or_else(|| {
            pair.1.as_ref().and_then(|mesh| {
                grids
                    .iter()
                    .find(|grid| artifact_source(grid) == artifact_source(mesh))
                    .cloned()
            })
        });
        let mesh = pair.1.or_else(|| {
            grid.as_ref().and_then(|grid| {
                meshes
                    .iter()
                    .find(|mesh| artifact_source(mesh) == artifact_source(grid))
                    .cloned()
            })
        });
        return validate_terrain_pair((grid, mesh), grids, meshes, scanner_terrain);
    }
    if let Some(grid) = grids.first() {
        let mesh = meshes
            .iter()
            .find(|mesh| artifact_source(mesh) == artifact_source(grid))
            .cloned();
        return validate_terrain_pair((Some(grid.clone()), mesh), grids, meshes, scanner_terrain);
    }
    validate_terrain_pair(
        (None, meshes.first().cloned()),
        grids,
        meshes,
        scanner_terrain,
    )
}

/// Exactly one ready choice per side (either side may be empty):
/// the sole imported terrain, with no real choice to offer.
pub(crate) fn sole_terrain_ready(grids: &[String], meshes: &[String]) -> bool {
    grids.len() <= 1 && meshes.len() <= 1 && (!grids.is_empty() || !meshes.is_empty())
}

/// Whether the map toolbar must offer the terrain selectors.
/// Hidden only for a sole ready pair that is actually selected:
/// a sole pair left unselected (None/None, or one side None)
/// keeps the selectors and Manage Map Imports reachable instead
/// of stranding the map with no terrain and no way to pick it.
/// Multiple ready choices always show, so a deliberate None
/// stays deliberate and reversible. No terrain at all shows
/// Manage Map Imports as recovery.
pub(crate) fn terrain_toolbar_needed(
    grids: &[String],
    meshes: &[String],
    pair: &TerrainPair,
) -> bool {
    if grids.len() > 1 || meshes.len() > 1 {
        return true;
    }
    if grids.is_empty() && meshes.is_empty() {
        return true;
    }
    pair.0 != grids.first().cloned() || pair.1 != meshes.first().cloned()
}

/// Stored selection, migrating `selected_map_profile` to both
/// sides (sub-metre profiles pair with their 1 m grid).
pub(crate) fn preference_terrain_pair(
    preferences: &serde_json::Value,
    grids: &[String],
    meshes: &[String],
    scanner_terrain: bool,
) -> TerrainPair {
    let raw: TerrainPair = if preferences.get("selected_terrain_grids").is_some()
        || preferences.get("selected_terrain_mesh").is_some()
    {
        (
            preferences["selected_terrain_grids"]
                .as_str()
                .map(str::to_owned),
            preferences["selected_terrain_mesh"]
                .as_str()
                .map(str::to_owned),
        )
    } else if let Some(legacy) = preferences["selected_map_profile"]
        .as_str()
        .filter(|id| *id != "legacy")
    {
        (
            crate::map_artifacts::grid_id_for(legacy),
            crate::map_artifacts::option(legacy).map(|_| legacy.to_owned()),
        )
    } else {
        return default_terrain_pair(grids, meshes, scanner_terrain);
    };
    let had_selection = raw.0.is_some() || raw.1.is_some();
    let pair = validate_terrain_pair(raw, grids, meshes, scanner_terrain);
    if pair.0.is_none()
        && pair.1.is_none()
        && (had_selection
            || preferences["terrain_selection_explicit"].as_bool() != Some(true)
            || sole_terrain_ready(grids, meshes))
    {
        // Stored artifacts were deleted, None/None was persisted
        // by an older build as a load-failure fallback rather than
        // a deliberate toolbar choice, or the sole ready terrain
        // was never selected (a fresh import landing on a stale
        // explicit None/None, with the toolbar hidden). Fall back
        // to the default pair. Deliberate None/None carries the
        // explicit marker and is preserved while multiple ready
        // choices keep the toolbar reachable.
        return default_terrain_pair(grids, meshes, scanner_terrain);
    }
    pair
}

fn terrain_selection_preferences(
    selected: &TerrainPair,
    attempted: &TerrainPair,
    selection_failed: bool,
    explicit: bool,
) -> serde_json::Value {
    let pair = if selection_failed {
        attempted
    } else {
        selected
    };
    serde_json::json!({
        "selected_terrain_grids": pair.0,
        "selected_terrain_mesh": pair.1,
        "terrain_selection_explicit": explicit,
    })
}

/// Map view state worth restoring next launch: which layer/cave slice,
/// where the map was centred, and scanner placements. Session-only
/// before, unlike pins/plans which already persisted.
fn default_true() -> bool {
    true
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct MapViewState {
    pub(crate) biome_step: usize,
    pub(crate) small_caves: bool,
    pub(crate) cave_step: usize,
    pub(crate) cave_height: f32,
    pub(crate) center: [f32; 2],
    pub(crate) zoom: f32,
    pub(crate) scanners: serde_json::Value,
    /// On by default, like the other save overlays. A saved
    /// preference from an earlier build still wins, so an
    /// explicit off stays off.
    #[serde(default = "default_true")]
    pub(crate) save_object_icons: bool,
    #[serde(default = "default_true")]
    pub(crate) save_floor_plans: bool,
    #[serde(default = "default_true")]
    pub(crate) save_show_interior: bool,
    #[serde(default = "default_true")]
    pub(crate) save_pda_signals: bool,
    #[serde(default = "default_true")]
    pub(crate) save_show_hidden_signals: bool,
    #[serde(default = "default_true")]
    pub(crate) show_compass: bool,
    #[serde(default = "default_true")]
    pub(crate) show_scale_bar: bool,
    #[serde(default = "default_true")]
    pub(crate) show_find_in_save: bool,
    #[serde(default = "default_true")]
    pub(crate) show_legends: bool,
}
impl Default for MapViewState {
    fn default() -> Self {
        Self {
            biome_step: 0,
            small_caves: false,
            cave_step: 0,
            cave_height: 0.0,
            center: [0.0; 2],
            zoom: 0.0,
            scanners: serde_json::Value::Null,
            save_object_icons: true,
            save_floor_plans: true,
            save_show_interior: true,
            save_pda_signals: true,
            save_show_hidden_signals: true,
            show_compass: true,
            show_scale_bar: true,
            show_find_in_save: true,
            show_legends: true,
        }
    }
}
impl MapViewState {
    /// Clamp a restored view to ranges the controls themselves enforce,
    /// so a hand-edited or stale file cannot put the map somewhere the
    /// GUI could never reach (or index a layer that does not exist).
    pub(crate) fn sanitized(mut self) -> Self {
        self.biome_step = self.biome_step.clamp(1, 5);
        self.cave_step = self.cave_step.min(64);
        if !self.cave_height.is_finite() {
            self.cave_height = -100.0;
        }
        self.cave_height = self.cave_height.clamp(MAP_DEPTH_MIN_Y, CAVE_HEIGHT_MAX_Y);
        for axis in &mut self.center {
            if !axis.is_finite() {
                *axis = 0.0;
            }
            *axis = axis.clamp(-10000.0, 10000.0);
        }
        if !self.zoom.is_finite() || self.zoom <= 0.0 {
            self.zoom = 1.0;
        }
        self.zoom = self.zoom.clamp(0.4, 150.0);
        self
    }
    pub(crate) fn capture(atlas: &Atlas) -> Self {
        Self {
            biome_step: atlas.biome_step.index(),
            small_caves: atlas.small_caves,
            cave_step: atlas.cave_step,
            cave_height: atlas.cave_height,
            center: atlas.center,
            zoom: atlas.zoom,
            scanners: atlas.planning.scanners_value(),
            save_object_icons: atlas.save_object_icons,
            save_floor_plans: atlas.save_floor_plans,
            save_show_interior: atlas.save_show_interior,
            save_pda_signals: atlas.save_pda_signals,
            save_show_hidden_signals: atlas.save_show_hidden_signals,
            show_compass: atlas.show_compass,
            show_scale_bar: atlas.show_scale_bar,
            show_find_in_save: atlas.show_find_in_save,
            show_legends: atlas.show_legends,
        }
    }
    pub(crate) fn apply(&self, atlas: &mut Atlas) {
        let view = self.clone().sanitized();
        atlas.biome_step = MapLayer::from_index(view.biome_step).unwrap_or(MapLayer::Surface);
        atlas.small_caves = view.small_caves;
        // cave_step indexes the small-cave names plus the height slice;
        // clamp against this game's list, not a bare constant.
        atlas.cave_step = view
            .cave_step
            .min(maps::small_cave_names_for(&atlas.meta).len());
        atlas.cave_height = view.cave_height;
        atlas.center = view.center;
        atlas.zoom = view.zoom;
        atlas.layer = if atlas.small_caves {
            if atlas.cave_step == maps::small_cave_names_for(&atlas.meta).len() {
                MapLayer::HeightSlice
            } else {
                MapLayer::SmallCaves
            }
        } else {
            atlas.biome_step
        };
        atlas.planning.restore_scanners(&view.scanners);
        atlas.save_object_icons = view.save_object_icons;
        atlas.save_floor_plans = view.save_floor_plans;
        atlas.save_show_interior = view.save_show_interior;
        atlas.save_pda_signals = view.save_pda_signals;
        atlas.save_show_hidden_signals = view.save_show_hidden_signals;
        atlas.show_compass = view.show_compass;
        atlas.show_scale_bar = view.show_scale_bar;
        atlas.show_find_in_save = view.show_find_in_save;
        atlas.show_legends = view.show_legends;
        atlas.dirty = true;
    }
}

/// Experimental viewers stay opt-in, including for preferences created by older builds.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Unfinished {
    pub(crate) map_3d: bool,
    pub(crate) object_renders: bool,
    pub(crate) alien_arches: bool,
    pub(crate) brine_pools: bool,
    pub(crate) blueprint_fragments: bool,
    /// Progression tool in Tools. Off by default; event data
    /// still imports with Events while it is hidden.
    pub(crate) progression: bool,
    pub(crate) mesh_depth: bool,
    /// GPU viewport Mesh Depth prototype under the Mesh Depth
    /// gate. Off by default; the sidecar stays the fallback and
    /// the export/web height source.
    pub(crate) mesh_depth_gpu: bool,
    /// Show the Object Filters panel in Map. Off by default.
    pub(crate) show_object_filter_list: bool,
    pub(crate) mcp: bool,
}
/// Coordinates independent screens and app-wide import/preferences state.
fn take_preserved_imports(
    current: setup::Setup,
    background: Vec<setup::Setup>,
) -> Vec<setup::Setup> {
    let mut preserved = background;
    if current.has_activity() {
        preserved.push(current);
    }
    preserved
}
/// Move the running (or queued) import for `game` out of the
/// background list, preferring the job actually running over one
/// still queued behind it, matching the footer representative.
/// Ownership moves by value: the caller drops the fresh idle
/// first-import form it replaces, so no duplicate setup page,
/// channel or log buffer is retained for the same import.
fn take_running_import_for(
    game: game_profile::Game,
    jobs: &mut Vec<setup::Setup>,
) -> Option<setup::Setup> {
    let index = jobs
        .iter()
        .position(|job| job.profile() == game && job.is_running() && !job.is_queued())
        .or_else(|| {
            jobs.iter()
                .position(|job| job.profile() == game && job.is_running())
        })?;
    Some(jobs.remove(index))
}
fn prune_finished_imports(jobs: Vec<setup::Setup>) -> Vec<setup::Setup> {
    let mut kept_finished = std::collections::HashSet::new();
    let mut retained = Vec::with_capacity(jobs.len());
    for job in jobs.into_iter().rev() {
        if job.is_running() || (job.has_activity() && kept_finished.insert(job.profile())) {
            retained.push(job);
        }
    }
    retained.reverse();
    retained
}
/// Terrain choices for one game: grid options first, mesh options second.
pub(crate) type MapChoices = (Vec<String>, Vec<String>);

pub(crate) struct DistributionApp {
    pub(crate) ai_control: crate::mcp::Config,
    pub(crate) ai_control_status: String,
    pub(crate) atlas: Option<Atlas>,
    pub(crate) map3d: map3d::Viewer,
    pub(crate) encyclopedia: encyclopedia::Encyclopedia,
    pub(crate) crafting: crafting::Crafting,
    pub(crate) planning_tools: planning::Tools,
    pub(crate) companion: companion::Dashboard,
    pub(crate) base_planner: base_planner::Planner,
    pub(crate) events: events::Events,
    pub(crate) text_size: f32,
    pub(crate) theme_name: crate::ui_polish::ThemeName,
    pub(crate) theme_dark: bool,
    pub(crate) marker_scale: f32,
    pub(crate) wrap_list_entries: bool,
    pub(crate) list_entry_scale: f32,
    /// Unfinished gate for the map Temperature section. Stored per
    /// game under the existing `show_temperature` preference key,
    /// off by default; hiding it also forces the overlay off.
    pub(crate) show_temperature: bool,
    /// Hide the floating game switcher on every screen. Off by
    /// default; global appearance preference.
    pub(crate) hide_game_switcher: bool,
    /// Trim Map Edge appearance setting. Mirrors the loaded map's
    /// flag so Settings can change it before a map loads; stored
    /// under the existing `trim_map_edge` preference key.
    pub(crate) trim_map_edge: bool,
    /// Biome Shading strength 0..=1 (Settings → Appearance).
    /// Global appearance preference like the theme; 1 is the
    /// original full strength.
    pub(crate) biome_shading: f32,
    /// Preferences exactly as loaded, so saving can preserve keys this
    /// build does not know about instead of dropping them.
    pub(crate) preferences: serde_json::Value,
    pub(crate) display: identifiers::DisplayOptions,
    pub(crate) unfinished: Unfinished,
    pub(crate) debug: debug::Options,
    pub(crate) debug_status: String,
    /// Running local web map server, started from Settings → Debug.
    /// Dropping it (Stop, or closing Atlas) stops the server.
    pub(crate) web_map: Option<crate::web_map::Server>,
    pub(crate) depth_window_open: bool,
    pub(crate) depth_pending: Option<maps::DepthParams>,
    pub(crate) resource_monitor: debug_resources::ResourceMonitor,
    pub(crate) screen: AppScreen,
    /// Foreground import job shown on the setup screen: the
    /// first-import form for a game with no imported dataset, or a
    /// section/profile import opened from a tab. Distinct from the
    /// Import Data tab (`AppScreen::ImportData`), which manages an
    /// existing dataset and opens jobs on this screen.
    pub(crate) setup_screen: setup::Setup,
    /// Whether the setup screen covers the tabs. Landing on a game
    /// with no imported dataset sets this; the Import Data tab is
    /// never the substitute for first-import setup.
    pub(crate) show_setup_screen: bool,
    /// Settings → Debug → Show Debug Import Menu: a full-screen
    /// overlay like the setup screen, listing every import script.
    /// An import opened from it covers it with the setup screen;
    /// Back there returns here, and Back to Settings leaves.
    pub(crate) show_debug_import_menu: bool,
    pub(crate) debug_import_menu: debug_import_menu::DebugImportMenu,
    pub(crate) background_imports: Vec<setup::Setup>,
    /// Games whose imported data changed while another game was
    /// active. Their next switch constructs fresh screens from disk,
    /// so no stale in-memory data is carried across; this set only
    /// records that the completion was deliberately not routed into
    /// the active game's reload path.
    pub(crate) changed_games: std::collections::HashSet<game_profile::Game>,
    pub(crate) data_manager: data_manager::Manager,
    pub(crate) map_restart: bool,
    pub(crate) profile_error: Option<String>,
    pub(crate) selected_terrain_grids: Option<String>,
    pub(crate) selected_terrain_mesh: Option<String>,
    pub(crate) terrain_selection_explicit: bool,
    pub(crate) terrain_selection_failed: bool,
    pub(crate) terrain_selection_attempted: TerrainPair,
    /// A Full/first import is pending for this game: when its map
    /// data lands, reset the terrain selection to the default
    /// pair for the newly imported set instead of carrying a
    /// stale explicit choice (including None/None) across.
    pub(crate) reset_terrain_on_import: bool,
    pub(crate) map_choices: Option<MapChoices>,
    pub(crate) map_choices_job: Option<std::sync::mpsc::Receiver<(u64, MapChoices)>>,
    pub(crate) map_choices_generation: u64,
    pub(crate) map_error: Option<String>,
    pub(crate) saves: saves::Saves,
    pub(crate) storage: storage::Settings,
    pub(crate) game_icons: game_icon::Icons,
    pub(crate) map_load_job: Option<std::sync::mpsc::Receiver<MapLoadResult>>,
    pub(crate) pending_terrain_pair: Option<TerrainPair>,
    pub(crate) pending_terrain_explicit: bool,
    pub(crate) map_load_generation: u64,
    pub(crate) global_search: crate::global_search::GlobalSearch,
    pub(crate) pending_game_switch: Option<game_profile::Game>,
}
pub(crate) enum MapLoadResult {
    Startup(Result<Box<InitialMap>, String>),
    ValidateReplacement(Result<(), String>),
    Profile {
        generation: u64,
        pair: TerrainPair,
        result: Result<Box<crate::map_profile_view::PreparedMapProfile>, String>,
    },
}
pub(crate) struct InitialMap {
    atlas: Atlas,
    pair: TerrainPair,
    attempted_pair: TerrainPair,
    selection_failed: bool,
    error: Option<String>,
}
fn depth_unapplied(applied: maps::DepthParams, pending: Option<maps::DepthParams>) -> bool {
    pending.is_some_and(|pending| pending.sanitized() != applied.sanitized())
}
fn invalidate_map_load_for_data_change(
    map_changed: bool,
    generation: &mut u64,
    job: &mut Option<std::sync::mpsc::Receiver<MapLoadResult>>,
    pending_profile: &mut Option<TerrainPair>,
) -> bool {
    let was_active = job.is_some();
    if map_changed {
        *generation = generation.wrapping_add(1);
        *job = None;
        *pending_profile = None;
    }
    was_active
}
fn load_initial_map(
    ctx: &egui::Context,
    data: &std::path::Path,
    preferences: &serde_json::Value,
    pair: TerrainPair,
) -> Result<InitialMap, String> {
    assets::load_directory(data)?;
    let mut atlas = Atlas::from_context(ctx);
    atlas.terrain_lod = preferences["terrain_lod"].as_bool().unwrap_or(true);
    atlas.render_floating_island = preferences["render_floating_island"]
        .as_bool()
        .unwrap_or(true);
    atlas.trim_map_edge = trim_map_edge_preference(preferences);
    atlas.show_markers = preferences["show_markers"].as_bool().unwrap_or(true);
    if let Ok(view) = serde_json::from_value::<MapViewState>(preferences["map_view"].clone()) {
        view.apply(&mut atlas);
    }
    let attempted_pair = pair.clone();
    let mut pair = pair;
    let mut error = None;
    let mut selection_failed = false;
    let composed = crate::map_artifacts::compose_view(data, pair.0.as_deref(), pair.1.as_deref())
        .and_then(|root| atlas.select_map_profile(ctx, &root));
    if let Err(message) = composed {
        error = Some(message);
        selection_failed = true;
        pair = (None, None);
        // Clear any legacy core grids so stale terrain never shows
        // as the active selection.
        if let Ok(root) = crate::map_artifacts::compose_view(data, None, None) {
            let _ = atlas.select_map_profile(ctx, &root);
        }
    }
    atlas.selected_terrain_grids = pair.0.clone();
    atlas.selected_terrain_mesh = pair.1.clone();
    if let Ok(bytes) = std::fs::read(data.join("tech-info.json"))
        && let Ok(info) = serde_json::from_slice(&bytes)
    {
        atlas.tech_info = info;
    }
    Ok(InitialMap {
        atlas,
        pair,
        attempted_pair,
        selection_failed,
        error,
    })
}
impl DistributionApp {
    pub(crate) fn companion_action(&mut self, ctx: &egui::Context, action: companion::Action) {
        match action {
            companion::Action::Import(section) => {
                self.open_setup_screen(setup::Setup::section_import(section.into()))
            }
            companion::Action::PickSite => {
                if let Some(atlas) = &mut self.atlas {
                    atlas.placing_site = true;
                    atlas.planning.placing = false;
                    atlas.placing_pin = false;
                    self.screen = AppScreen::Map;
                } else {
                    self.open_setup_screen(setup::Setup::section_import("map".into()));
                }
            }
            companion::Action::Map { tech, position } => {
                if let Some(atlas) = &mut self.atlas {
                    if let Some(p) = position {
                        atlas.center = [p[0], p[2]];
                        atlas.goto_marker = Some([p[0], p[2]]);
                        atlas.zoom = 5.;
                        if let Some(index) = map_index(&atlas.meta, p[0], p[2])
                            && let Some((layer, _)) = atlas
                                .maps
                                .iter()
                                .enumerate()
                                .filter(|(i, _)| *i > 0 && *i < MapLayer::MAJOR.len())
                                .filter_map(|(i, m)| {
                                    let h = *m.heights.get(index)?;
                                    h.is_finite()
                                        .then_some((MapLayer::from_index(i)?, (h - p[1]).abs()))
                                })
                                .min_by(|a, b| a.1.total_cmp(&b.1))
                        {
                            // biome_step must equal layer: the map GUI
                            // re-derives layer from it every frame.
                            atlas.set_biome_layer(layer);
                            atlas.reset_map_selection();
                        }
                    }
                    if let Some(tech) = tech {
                        let mut available = atlas
                            .object_counts
                            .iter()
                            .enumerate()
                            .filter(|(_, n)| **n > 0)
                            .map(|(i, _)| i)
                            .collect::<BTreeSet<_>>();
                        for ((biome, mask), count) in &atlas.global_slot_counts {
                            if *count == 0 {
                                continue;
                            }
                            if let Some(entries) = atlas.meta.candidates.get(&biome.to_string()) {
                                for c in entries {
                                    if c.weight > 0.
                                        && 1u32.checked_shl(c.slot).is_some_and(|m| mask & m != 0)
                                    {
                                        available.insert(c.entity);
                                    }
                                }
                            }
                        }
                        let mut targets = BTreeSet::from([tech.clone()]);
                        let select = |targets: &BTreeSet<String>| {
                            atlas
                                .meta
                                .types
                                .iter()
                                .enumerate()
                                .filter(|(i, e)| available.contains(i) && targets.contains(&e.tech))
                                .map(|(i, _)| i)
                                .collect::<BTreeSet<_>>()
                        };
                        let mut selected = select(&targets);
                        if selected.is_empty() {
                            self.crafting.ensure_loaded();
                            targets = self.crafting.map_ingredients(&tech);
                            selected = select(&targets);
                        }
                        if selected.is_empty() {
                            self.companion.report("No imported world locations were found for this item or its ingredients.".into());
                            return;
                        }
                        atlas.selected = selected;
                        atlas.filters.selected.clear();
                        atlas.search.clear();
                        atlas.placed = true;
                        atlas.spawn = true;
                        atlas.only_current_layer = false;
                        atlas.dirty = true;
                        if position.is_none() {
                            atlas.center = [0., 0.];
                            atlas.zoom = 1.;
                        }
                    }
                    self.screen = AppScreen::Map;
                } else {
                    self.open_setup_screen(setup::Setup::section_import("map".into()));
                }
            }
            companion::Action::Marker { name, position } => {
                if let Some(atlas) = &mut self.atlas {
                    let pin = CustomPin {
                        name: name.clone(),
                        position: [position[0], position[2]],
                        height: Some(position[1]),
                        color: default_pin_color(),
                    };
                    if !atlas
                        .pins
                        .iter()
                        .any(|old| old.name == pin.name && old.position == pin.position)
                    {
                        atlas.pins.push(pin);
                        persistence::save(
                            &game_profile::state_dir().join("markers.json"),
                            &atlas.pins,
                        );
                        self.companion.report(format!("Marker added for {name}."));
                    } else {
                        self.companion
                            .report(format!("A marker for {name} is already there."));
                    }
                    atlas.center = [position[0], position[2]];
                    atlas.goto_marker = Some([position[0], position[2]]);
                    self.screen = AppScreen::Map;
                } else {
                    self.open_setup_screen(setup::Setup::section_import("map".into()));
                }
            }
            companion::Action::PlanSite { depth, daylight } => {
                self.base_planner.open_at_site(depth, daylight);
                self.screen = AppScreen::BasePlanning;
            }
            companion::Action::Blueprint(tech) => {
                self.companion.view = companion::View::Blueprints;
                self.planning_tools.select_blueprint(tech);
                self.screen = AppScreen::PlanningTools;
            }
            companion::Action::Entry(id) => {
                if self.encyclopedia.select_entry(&id) {
                    self.screen = AppScreen::Encyclopedia;
                } else {
                    self.companion
                        .report("That PDA entry is not in the imported Encyclopedia.".into());
                }
            }
            companion::Action::Event(id) => {
                // Completion event rows open Events, whether or
                // not the Unfinished Progression tool is enabled.
                self.events.select_entry(&id);
                self.screen = AppScreen::Events;
            }
            companion::Action::Base { plan, replace } => {
                match self.base_planner.load_shared(plan, replace) {
                    Ok(()) => self.screen = AppScreen::BasePlanning,
                    Err(e) => self.companion.report(e),
                }
            }
            companion::Action::ExportBaseModel { name, plan, path } => {
                match self.base_planner.export_shared_model(ctx, name, plan, path) {
                    Ok(()) => self
                        .companion
                        .report_persistent("Exporting 3D model…".into()),
                    Err(e) => self.companion.report(e),
                }
            }
        }
    }
    pub(crate) fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::from_context_async(&cc.egui_ctx)
    }
    #[cfg(test)]
    pub(crate) fn from_context(ctx: &egui::Context) -> Self {
        Self::from_context_mode(ctx, false)
    }
    fn from_context_async(ctx: &egui::Context) -> Self {
        Self::from_context_mode(ctx, true)
    }
    fn from_context_mode(ctx: &egui::Context, background_map_load: bool) -> Self {
        game_profile::activate(game_profile::active());
        apply_atlas_theme(ctx, 18.0);
        // A corrupt preferences file is backed up and reported by
        // load_state, never silently replaced and overwritten on exit.
        // Loading as a map also rejects valid JSON that is not an object.
        let preferences = serde_json::Value::Object(persistence::load_state(
            &game_profile::state_dir().join("preferences.json"),
            serde_json::Map::new(),
        ));
        let preferences_notice = preferences_version(&preferences).is_none().then(|| {
            "preferences.json uses a newer settings format than this build understands, so it was left untouched and defaults are being used. Settings changed now will not be saved.".to_owned()
        });
        let text_size = preferences["text_size"]
            .as_f64()
            .filter(|v| v.is_finite())
            .unwrap_or(18.0)
            .clamp(14.0, 26.0) as f32;
        let marker_scale = preferences["marker_scale"]
            .as_f64()
            .filter(|v| v.is_finite())
            .unwrap_or(1.0)
            .clamp(0.5, 3.0) as f32;
        let mut unfinished: Unfinished =
            serde_json::from_value(preferences["unfinished"].clone()).unwrap_or_default();
        let ai_control = crate::mcp::Config::load();
        if ai_control.enabled {
            // MCP settings are hidden until the Debug MCP checkbox
            // is on, but an already enabled setup must never keep
            // running with its controls hidden.
            unfinished.mcp = true;
        }
        // Appearance is global across games: per-game preferences made
        // switching/importing the other game revert to Atlas Dark.
        let appearance = persistence::load_state(
            &setup::app_dir().join("appearance.json"),
            serde_json::Map::new(),
        );
        let saved_theme = appearance
            .get("theme")
            .and_then(|v| v.as_str())
            .or_else(|| preferences["theme"].as_str())
            .unwrap_or("atlas");
        let saved_theme_dark = appearance
            .get("theme_dark")
            .and_then(|v| v.as_bool())
            .or_else(|| preferences["theme_dark"].as_bool())
            .unwrap_or(true);
        let (theme_name, theme_dark) =
            crate::ui_polish::ThemeName::from_saved(saved_theme, saved_theme_dark);
        let hide_game_switcher = appearance
            .get("hide_game_switcher")
            .and_then(|v| v.as_bool())
            .or_else(|| preferences["hide_game_switcher"].as_bool())
            .unwrap_or(false);
        game_profile::set_switcher_hidden(hide_game_switcher);
        let biome_shading = maps::sanitize_biome_shading(
            appearance
                .get("biome_shading")
                .and_then(|v| v.as_f64())
                .or_else(|| preferences["biome_shading"].as_f64())
                .map(|v| v as f32)
                .unwrap_or(1.0),
        );
        maps::set_biome_shading(biome_shading);
        let wrap_list_entries = preferences["wrap_list_entries"]
            .as_bool()
            .unwrap_or(crate::ui_polish::DEFAULT_LIST_ENTRY_WRAP);
        let list_entry_scale = preferences["list_entry_scale"]
            .as_f64()
            .filter(|v| v.is_finite())
            .unwrap_or(1.0)
            .clamp(0.75, 1.75) as f32;
        crate::ui_polish::set_list_entry_options(wrap_list_entries, list_entry_scale);
        apply_theme(ctx, text_size, theme_name, theme_dark);
        let data = storage::data_dir();
        // Read and parse the manifest once, with a size cap; it is small
        // metadata, never a dataset.
        let manifest = std::fs::metadata(data.join("manifest.json"))
            .ok()
            .filter(|meta| meta.len() <= 4 * 1024 * 1024)
            .and_then(|_| std::fs::read(data.join("manifest.json")).ok())
            .map(|bytes| {
                serde_json::from_slice::<serde_json::Value>(&bytes)
                    .map_err(|e| e.to_string())
                    .and_then(|m| game_profile::validate_manifest(&m, game_profile::active()))
            });
        // Readiness is explicit: missing dataset = first import,
        // corrupt/wrong-game/missing-metadata = setup/repair, valid
        // dataset with failed sections = open with section gating.
        let readiness = setup::dataset_readiness(&data, game_profile::active());
        let data_ready = readiness == setup::DatasetReadiness::Ready;
        let profile_error = match &readiness {
            setup::DatasetReadiness::Repair(message) | setup::DatasetReadiness::Future(message) => {
                Some(message.clone())
            }
            _ => None,
        };
        let error = profile_error.clone();
        let (mut atlas, mut error) = if data_ready && !background_map_load {
            match manifest
                .clone()
                .unwrap_or_else(|| Err("Manifest is missing or too large".into()))
                .and_then(|_| assets::load_directory(&data))
            {
                Ok(()) => (Some(Atlas::from_context(ctx)), None),
                Err(error) => (None, Some(error)),
            }
        } else {
            (None, error)
        };
        if let Some(atlas) = &mut atlas {
            atlas.terrain_lod = preferences["terrain_lod"].as_bool().unwrap_or(true);
            atlas.render_floating_island = preferences["render_floating_island"]
                .as_bool()
                .unwrap_or(true);
            atlas.trim_map_edge = trim_map_edge_preference(&preferences);
            atlas.show_markers = preferences["show_markers"].as_bool().unwrap_or(true);
            if let Ok(view) =
                serde_json::from_value::<MapViewState>(preferences["map_view"].clone())
            {
                view.apply(atlas);
            }
        }
        let ((grid_choices, mesh_choices), startup_statuses) = terrain_choices_with_statuses(&data);
        let mut pair = preference_terrain_pair(
            &preferences,
            &grid_choices,
            &mesh_choices,
            game_profile::capabilities().scanner_terrain,
        );
        let terrain_selection_attempted = pair.clone();
        let terrain_selection_explicit = preferences["terrain_selection_explicit"].as_bool()
            == Some(true)
            || pair.0.is_some()
            || pair.1.is_some();
        let mut terrain_selection_failed = false;
        if let Some(atlas) = &mut atlas {
            let composed = crate::map_artifacts::compose_view_with_statuses(
                &data,
                pair.0.as_deref(),
                pair.1.as_deref(),
                &startup_statuses,
            )
            .and_then(|root| atlas.select_map_profile(ctx, &root));
            match composed {
                Ok(()) => error = None,
                Err(message) => {
                    error = Some(message);
                    terrain_selection_failed = true;
                    pair = (None, None);
                    if let Ok(root) = crate::map_artifacts::compose_view_with_statuses(
                        &data,
                        None,
                        None,
                        &startup_statuses,
                    ) {
                        let _ = atlas.select_map_profile(ctx, &root);
                    }
                }
            }
            atlas.selected_terrain_grids = pair.0.clone();
            atlas.selected_terrain_mesh = pair.1.clone();
        }
        let selected_root = crate::map_artifacts::compose_view_with_statuses(
            &data,
            pair.0.as_deref(),
            pair.1.as_deref(),
            &startup_statuses,
        )
        .unwrap_or_else(|_| data.clone());
        if !background_map_load
            && let Some(atlas) = &mut atlas
            && let Ok(bytes) = std::fs::read(data.join("tech-info.json"))
            && let Ok(info) = serde_json::from_slice(&bytes)
        {
            atlas.tech_info = info;
        }
        // No imported dataset for this game (no manifest) lands on
        // the first-import setup screen, for every game. The Import
        // Data tab is not the substitute: it manages an existing
        // dataset. The tab underneath is the map, so Back from
        // setup and a completed first import both land there.
        let debug = debug::Options::load(&setup::app_dir());
        maps::set_nearest_neighbour_map(debug.nearest_neighbour_map);
        let show_setup_screen = !data_ready;
        let map_expected =
            atlas.is_some() || background_map_load && data_ready && profile_error.is_none();
        let initial_screen = if !show_setup_screen
            && unfinished.map_3d
            && game_profile::capabilities().map_3d
            && !map_expected
            && pair.1.is_some()
        {
            AppScreen::Map3d
        } else {
            AppScreen::Map
        };
        // Construct the state-owning screens before draining load
        // notices, so a corrupt planner/crafting/pins file is reported
        // in-window at startup alongside any map error.
        let crafting = crafting::Crafting::new_lazy(data.clone(), game_profile::state_dir());
        let base_planner = base_planner::Planner::new_lazy(data.clone(), game_profile::state_dir());
        let mut notices = persistence::take_notices();
        if let Some(notice) = preferences_notice {
            notices.push(notice);
        }
        if !notices.is_empty() {
            error = Some(match error {
                Some(existing) => format!("{existing}\n{}", notices.join("\n")),
                None => notices.join("\n"),
            });
        }
        let can_start_map_load = background_map_load
            && data_ready
            && manifest.as_ref().is_some_and(Result::is_ok)
            && profile_error.is_none();
        let mut app = Self {
            ai_control,
            ai_control_status: String::new(),
            atlas,
            map3d: map3d::Viewer::new(selected_root),
            encyclopedia: encyclopedia::Encyclopedia::new_lazy(data.clone()),
            crafting,
            planning_tools: Default::default(),
            companion: Default::default(),
            base_planner,
            events: events::Events::new_lazy(data.clone()),
            text_size,
            theme_name,
            theme_dark,
            marker_scale,
            wrap_list_entries,
            list_entry_scale,
            show_temperature: preferences["show_temperature"].as_bool().unwrap_or(false),
            hide_game_switcher,
            trim_map_edge: trim_map_edge_preference(&preferences),
            biome_shading,
            display: serde_json::from_value(preferences["display"].clone()).unwrap_or_default(),
            preferences,
            unfinished,
            debug,
            debug_status: String::new(),
            web_map: None,
            depth_window_open: false,
            depth_pending: None,
            resource_monitor: debug_resources::ResourceMonitor::new(setup::app_dir()),
            screen: initial_screen,
            setup_screen: setup::Setup::first_import(error.clone()),
            show_setup_screen,
            show_debug_import_menu: false,
            debug_import_menu: Default::default(),
            background_imports: Vec::new(),
            changed_games: Default::default(),
            data_manager: Default::default(),
            map_restart: false,
            profile_error,
            selected_terrain_grids: pair.0.clone(),
            selected_terrain_mesh: pair.1.clone(),
            terrain_selection_explicit,
            terrain_selection_failed,
            terrain_selection_attempted,
            reset_terrain_on_import: show_setup_screen,
            // Seed from the startup verification: first switch to
            // Map costs no further artifact verification.
            map_choices: Some((grid_choices, mesh_choices)),
            map_choices_job: None,
            map_choices_generation: 0,
            map_error: error,
            saves: Default::default(),
            storage: Default::default(),
            game_icons: Default::default(),
            map_load_job: None,
            pending_terrain_pair: None,
            pending_terrain_explicit: false,
            map_load_generation: 0,
            global_search: Default::default(),
            pending_game_switch: None,
        };
        if can_start_map_load {
            app.start_initial_map_load(ctx, data);
        }
        app
    }
    fn recover_default_terrain_selection(&mut self, data: &std::path::Path) {
        if self.terrain_selection_failed
            || (self.selected_terrain_grids.is_none() && self.selected_terrain_mesh.is_none())
        {
            let (grids, meshes) = terrain_choices(data);
            // Auto-repair None/None after a failure, when it was
            // never an explicit choice, or when the sole ready
            // terrain is sitting unselected. A deliberate
            // None/None with multiple ready choices is preserved:
            // the toolbar stays reachable there.
            if !(self.terrain_selection_failed
                || !self.terrain_selection_explicit
                || sole_terrain_ready(&grids, &meshes))
            {
                return;
            }
            let pair = default_terrain_pair(
                &grids,
                &meshes,
                game_profile::capabilities().scanner_terrain,
            );
            if pair.0.is_some() || pair.1.is_some() {
                self.selected_terrain_grids = pair.0.clone();
                self.selected_terrain_mesh = pair.1.clone();
                self.terrain_selection_attempted = pair;
                self.terrain_selection_failed = false;
            }
        }
    }
    fn start_initial_map_load(&mut self, ctx: &egui::Context, data: std::path::PathBuf) {
        self.recover_default_terrain_selection(&data);
        let context = ctx.clone();
        let preferences = self.preferences.clone();
        let pair = (
            self.selected_terrain_grids.clone(),
            self.selected_terrain_mesh.clone(),
        );
        self.map_load_job = Some(crate::worker::spawn(ctx.clone(), move || {
            MapLoadResult::Startup(
                load_initial_map(&context, &data, &preferences, pair).map(Box::new),
            )
        }));
    }
    pub(crate) fn save_preferences(&self) {
        let mut known = serde_json::json!({"text_size":self.text_size,"theme":self.theme_name.key(),"theme_dark":self.theme_dark,"marker_scale":self.marker_scale,"wrap_list_entries":self.wrap_list_entries,"list_entry_scale":self.list_entry_scale,"show_temperature":self.show_temperature,"hide_game_switcher":self.hide_game_switcher,"display":self.display,"unfinished":self.unfinished});
        if let Some(selection) = terrain_selection_preferences(
            &(
                self.selected_terrain_grids.clone(),
                self.selected_terrain_mesh.clone(),
            ),
            &self.terrain_selection_attempted,
            self.terrain_selection_failed,
            self.terrain_selection_explicit,
        )
        .as_object()
        {
            for (key, value) in selection {
                known[key] = value.clone();
            }
        }
        // Only write the atlas-owned toggles when an atlas actually
        // loaded. Writing defaults for a failed load used to reset a
        // stored false to true; leaving the keys out of `known` keeps
        // whatever was loaded (merged_preferences preserves them).
        // Trim Map Edge is an Appearance setting initialised from
        // the stored value, so writing it always is exact, map or not.
        known["trim_map_edge"] = serde_json::json!(self.trim_map_edge);
        known["biome_shading"] = serde_json::json!(self.biome_shading);
        if let Some(atlas) = &self.atlas {
            known["render_floating_island"] = serde_json::json!(atlas.render_floating_island);
            known["terrain_lod"] = serde_json::json!(atlas.terrain_lod);
            known["show_markers"] = serde_json::json!(atlas.show_markers);
            known["map_view"] = serde_json::json!(MapViewState::capture(atlas));
        }
        // A preferences file from a newer schema is never rewritten by
        // this build (merged_preferences returns None); the user was
        // told at startup that settings would not be saved.
        if let Some(merged) = merged_preferences(&self.preferences, known) {
            persistence::save(&game_profile::state_dir().join("preferences.json"), &merged);
        }
        persistence::save(
            &setup::app_dir().join("appearance.json"),
            &serde_json::json!({"theme": self.theme_name.key(), "theme_dark": self.theme_dark, "hide_game_switcher": self.hide_game_switcher, "biome_shading": self.biome_shading}),
        );
    }
    // Refresh independent tabs after import; an already loaded map may require a restart.
    pub(crate) fn open_setup_screen(&mut self, mut next: setup::Setup) {
        next.mesh_depth_feature = self.unfinished.mesh_depth;
        let previous = std::mem::replace(&mut self.setup_screen, next);
        if previous.has_activity() {
            self.background_imports.push(previous);
        }
        self.prune_finished_imports();
        self.show_setup_screen = true;
    }
    pub(crate) fn show_setup_from_debug(&mut self) {
        if self.setup_screen.has_activity() {
            self.show_setup_screen = true;
        } else {
            // The Full setup screen: completing it resets the
            // terrain selection to the new default pair.
            self.reset_terrain_on_import = true;
            self.open_setup_screen(setup::Setup::first_import(None));
        }
    }
    /// Bound retained import state. Running/queued jobs are never
    /// pruned. Finished jobs keep only the most recent one per game
    /// for Details/log inspection; older finished receivers, capped
    /// logs and telemetry are dropped instead of accumulating across
    /// repeated imports and game switches.
    fn prune_finished_imports(&mut self) {
        self.background_imports =
            prune_finished_imports(std::mem::take(&mut self.background_imports));
    }
    pub(crate) fn poll_imports(&mut self, ctx: &egui::Context) {
        let mut completed = Vec::new();
        let mut completed_current = false;
        let mut completed_current_map = false;
        for (index, setup) in std::iter::once(&mut self.setup_screen)
            .chain(self.background_imports.iter_mut())
            .enumerate()
        {
            setup.poll();
            if setup.finished {
                setup.finished = false;
                let succeeded = setup.ready;
                setup.ready = false;
                if succeeded && index == 0 && setup.profile() == game_profile::active() {
                    completed_current = true;
                    completed_current_map = setup.changes_map();
                }
                completed.push((
                    setup.profile(),
                    setup.changed_profile(),
                    setup.changes_map(),
                    succeeded,
                ));
            }
        }
        // Completing a background job must not close another import’s setup page.
        // Only the setup currently being displayed owns this transition.
        if completed_current {
            self.completed_setup_screen_navigation(completed_current_map);
        }
        self.prune_finished_imports();
        for (game, profile, map, succeeded) in completed {
            if game != game_profile::active() {
                // Do not reload/invalidate the active game's map,
                // tabs, textures or profile cache for the other
                // game's import. Switching to that game rebuilds
                // its screens from the newly published data.
                self.changed_games.insert(game);
            } else if let Some(id) = profile {
                self.profile_changed(ctx, &id);
            } else {
                if map && !succeeded {
                    // A failed Full/first import must not reset a
                    // selection over terrain it did not replace.
                    self.reset_terrain_on_import = false;
                }
                self.changed_data(ctx, map);
            }
        }
    }
    fn poll_map_load(&mut self, ctx: &egui::Context) {
        let Some(result) = crate::worker::poll(&mut self.map_load_job) else {
            return;
        };
        match result {
            Ok(MapLoadResult::Startup(Ok(loaded))) => {
                let root = loaded.atlas.map_data_root.clone();
                self.selected_terrain_grids = loaded.pair.0.clone();
                self.selected_terrain_mesh = loaded.pair.1.clone();
                self.terrain_selection_attempted = loaded.attempted_pair;
                self.terrain_selection_failed = loaded.selection_failed;
                self.atlas = Some(loaded.atlas);
                self.map3d.set_root(root);
                self.map_error = loaded.error;
                crate::runtime_log::event("map.load.complete", || {
                    serde_json::json!({
                        "grids": self.selected_terrain_grids,
                        "mesh": self.selected_terrain_mesh,
                    })
                });
            }
            Ok(MapLoadResult::Startup(Err(error))) => {
                crate::runtime_log::event(
                    "map.load.failed",
                    || serde_json::json!({"error": error}),
                );
                self.map_error = Some(error);
            }
            Ok(MapLoadResult::ValidateReplacement(Ok(()))) => {
                self.map_error = None;
            }
            Ok(MapLoadResult::ValidateReplacement(Err(error))) => {
                self.map_error = Some(error);
            }
            Ok(MapLoadResult::Profile {
                generation,
                pair,
                result,
            }) if generation == self.map_load_generation => {
                self.pending_terrain_pair = None;
                match result {
                    Ok(prepared) => {
                        let root = prepared.root().to_path_buf();
                        if let Some(atlas) = &mut self.atlas {
                            atlas.install_map_profile(ctx, *prepared);
                            atlas.selected_terrain_grids = pair.0.clone();
                            atlas.selected_terrain_mesh = pair.1.clone();
                            self.map3d.set_root(root);
                            self.selected_terrain_grids = pair.0.clone();
                            self.selected_terrain_mesh = pair.1.clone();
                            self.terrain_selection_attempted = pair.clone();
                            self.terrain_selection_failed = false;
                            self.terrain_selection_explicit = self.pending_terrain_explicit;
                            self.map_error = None;
                            crate::runtime_log::event(
                                "map.profile.loaded",
                                || serde_json::json!({"grids": pair.0, "mesh": pair.1}),
                            );
                        } else {
                            self.map_error = Some("No Active Map".into());
                        }
                    }
                    Err(error) => {
                        crate::runtime_log::event(
                            "map.profile.select_failed",
                            || serde_json::json!({"grids": pair.0, "mesh": pair.1, "error": error}),
                        );
                        self.map_error = Some(error);
                    }
                }
            }
            Ok(MapLoadResult::Profile { .. }) => {}
            Err(error) => {
                self.pending_terrain_pair = None;
                self.map_error = Some(error.into());
            }
        }
    }
    pub(crate) fn completed_setup_screen_navigation(&mut self, map: bool) {
        let was_displayed = self.show_setup_screen;
        self.show_setup_screen = false;
        // A debug script import returns to the Debug Import Menu,
        // not the map, so the refreshed row state is visible.
        if self.show_debug_import_menu {
            self.debug_import_menu.refresh();
            return;
        }
        if was_displayed && map {
            self.screen = AppScreen::Map;
        }
    }
    pub(crate) fn import_queue_ui(&mut self, ctx: &egui::Context) {
        // One footer row per game lane. Same-game jobs are serial, so
        // the running (or most recent) job represents that lane and
        // queued same-game jobs are counted in its info text. This
        // keeps both games visible with targeted Details/Cancel,
        // without an unbounded stack of rows for a long queue.
        #[derive(Clone)]
        struct JobRow {
            id: Option<usize>,
            game: game_profile::Game,
            running: bool,
            status: String,
            progress: f32,
            info: String,
            remaining: String,
        }
        let mut all_jobs = Vec::new();
        if self.setup_screen.has_activity() {
            all_jobs.push((None, &self.setup_screen));
        }
        for (index, setup) in self.background_imports.iter().enumerate() {
            if setup.has_activity() {
                all_jobs.push((Some(index), setup));
            }
        }
        if all_jobs.is_empty() {
            return;
        }
        let mut rows: Vec<JobRow> = Vec::new();
        for game in game_profile::Game::ALL {
            let lane: Vec<_> = all_jobs
                .iter()
                .filter(|(_, setup)| setup.profile() == game)
                .collect();
            if lane.is_empty() {
                continue;
            }
            let representative = lane
                .iter()
                .find(|(_, setup)| setup.is_running() && !setup.is_queued())
                .or_else(|| lane.iter().find(|(_, setup)| setup.is_running()))
                .unwrap_or_else(|| lane.last().unwrap());
            let (id, setup) = **representative;
            let queued = lane
                .iter()
                .filter(|(job_id, job)| *job_id != id && job.is_queued())
                .count();
            let (status, footer_progress, mut info, _step_remaining) = setup.footer();
            if queued > 0 {
                info.push_str(&format!(", {queued} in queue"));
            }
            rows.push(JobRow {
                id,
                game,
                running: setup.is_running(),
                status,
                progress: if setup.is_running() {
                    setup.overall_fraction().unwrap_or(f32::NAN)
                } else {
                    footer_progress
                },
                info,
                remaining: if setup.is_running() {
                    setup.eta_text()
                } else {
                    String::new()
                },
            });
        }
        let menu_jobs: Vec<_> = all_jobs
            .iter()
            .map(|(id, setup)| (*id, setup.label()))
            .collect();
        let mut details = None;
        let mut cancel: Option<(Option<usize>, bool)> = None;
        egui::TopBottomPanel::bottom("background_import_queue").show(ctx, |ui| {
            for row in &rows {
                crate::status_bar::row(
                    ui,
                    row.running,
                    &row.status,
                    row.progress,
                    &row.info,
                    &row.remaining,
                    |ui| {
                        if ui
                            .button(if row.running { "Cancel" } else { "Close" })
                            .hover_text_once(format!(
                                "{} {} import",
                                if row.running { "Cancel" } else { "Close" },
                                row.game.label()
                            ))
                            .clicked()
                        {
                            cancel = Some((row.id, row.running));
                        }
                        if menu_jobs.len() == 1 {
                            if ui.button("Details").clicked() {
                                details = Some(row.id);
                            }
                        } else {
                            ui.menu_button("Details", |ui| {
                                for (id, label) in &menu_jobs {
                                    if ui.button(label).clicked() {
                                        details = Some(*id);
                                        ui.close();
                                    }
                                }
                            });
                        }
                    },
                );
            }
        });
        if let Some(id) = details {
            if let Some(index) = id {
                let mut selected = self.background_imports.remove(index);
                selected.show_details();
                self.open_setup_screen(selected);
            } else {
                self.setup_screen.show_details();
                self.show_setup_screen = true;
            }
        } else if let Some((id, running)) = cancel {
            if let Some(index) = id {
                if running {
                    self.background_imports[index].request_cancel();
                } else {
                    // Dropping the finished Setup drops its receiver,
                    // capped logs and telemetry; no worker remains.
                    self.background_imports.remove(index);
                }
            } else if running {
                self.setup_screen.request_cancel();
            } else {
                // Close dismisses the finished status entry; it
                // does not navigate away from Basic Setup or
                // whichever screen is currently shown.
                self.setup_screen.dismiss_finished();
            }
        }
        self.setup_screen.cancel_confirmation(ctx);
        for setup in &mut self.background_imports {
            setup.cancel_confirmation(ctx);
        }
        if rows.iter().any(|row| row.running) {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }
    /// Refresh toolbar choices in the background after a data
    /// change: verification hashes palette PNGs and stats every
    /// tile, which must not run synchronously on tab switch.
    /// Generation-tagged so a stale result never installs.
    fn refresh_map_choices(&mut self, ctx: &egui::Context) {
        self.map_choices_generation = self.map_choices_generation.wrapping_add(1);
        let generation = self.map_choices_generation;
        self.map_choices = None;
        let game = game_profile::active();
        let root = storage::data_dir();
        self.map_choices_job = Some(crate::worker::spawn(ctx.clone(), move || {
            let statuses = crate::map_artifacts::statuses_for(game, &root);
            (generation, crate::map_artifacts::choices_from(&statuses))
        }));
    }
    fn poll_map_choices(&mut self) {
        if let Some(result) = crate::worker::poll(&mut self.map_choices_job)
            && let Ok((generation, choices)) = result
            && generation == self.map_choices_generation
        {
            self.map_choices = Some(choices);
        }
    }
    pub(crate) fn changed_data(&mut self, ctx: &egui::Context, map: bool) {
        let map_load_was_active = invalidate_map_load_for_data_change(
            map,
            &mut self.map_load_generation,
            &mut self.map_load_job,
            &mut self.pending_terrain_pair,
        );
        self.game_icons.invalidate();
        self.global_search.invalidate();
        self.refresh_map_choices(ctx);
        self.companion.invalidate();
        planning::invalidate(&storage::data_dir());
        self.data_manager.invalidate();
        self.map3d.reload();
        if let Some(atlas) = &mut self.atlas {
            atlas.aurora_models = Default::default();
            atlas.base_models = Default::default();
        }
        // Tabs reload lazily on next visit instead of all reloading here.
        self.encyclopedia.invalidate();
        self.crafting.invalidate();
        self.base_planner.invalidate();
        self.events.invalidate();
        if let Some(atlas) = &mut self.atlas
            && let Ok(bytes) = std::fs::read(storage::data_dir().join("tech-info.json"))
            && let Ok(info) = serde_json::from_slice(&bytes)
        {
            atlas.tech_info = info;
        }
        if map {
            if self.reset_terrain_on_import {
                // Full/first import landed: select the default
                // pair for the newly imported terrain, dropping
                // any stale explicit choice. Applied here, before
                // the restart-or-reload decision, so the reset is
                // what persists either way.
                self.reset_terrain_on_import = false;
                let (grids, meshes) = terrain_choices(&storage::data_dir());
                let pair = default_terrain_pair(
                    &grids,
                    &meshes,
                    game_profile::capabilities().scanner_terrain,
                );
                self.selected_terrain_grids = pair.0.clone();
                self.selected_terrain_mesh = pair.1.clone();
                self.terrain_selection_attempted = pair;
                self.terrain_selection_failed = false;
                self.terrain_selection_explicit = false;
            }
            if let Some(atlas) = &mut self.atlas {
                eframe::App::on_exit(atlas, None);
            }
            self.atlas = None;
            self.map_restart = assets::is_loaded() || map_load_was_active;
        }
        let root = storage::data_dir();
        if self.atlas.is_none() && self.map_load_job.is_none() {
            if self.map_restart {
                let root = root.clone();
                self.map_load_job = Some(crate::worker::spawn(ctx.clone(), move || {
                    MapLoadResult::ValidateReplacement(assets::validate_directory(&root))
                }));
            } else {
                self.start_initial_map_load(ctx, root);
            }
        }
    }
    pub(crate) fn select_terrain_pair(&mut self, ctx: &egui::Context, pair: TerrainPair) {
        self.select_terrain_pair_with_explicit(ctx, pair, true);
    }
    fn select_terrain_pair_with_explicit(
        &mut self,
        ctx: &egui::Context,
        pair: TerrainPair,
        explicit: bool,
    ) {
        self.select_terrain_pair_with_statuses(ctx, pair, explicit, None);
    }
    fn select_terrain_pair_with_statuses(
        &mut self,
        ctx: &egui::Context,
        pair: TerrainPair,
        explicit: bool,
        statuses: Option<crate::map_artifacts::Statuses>,
    ) {
        if self.map_load_job.is_some() {
            return;
        }
        let core = storage::data_dir();
        let ((grids, meshes), statuses) = match statuses {
            Some(statuses) => (crate::map_artifacts::choices_from(&statuses), statuses),
            None => terrain_choices_with_statuses(&core),
        };
        self.map_choices = Some((grids.clone(), meshes.clone()));
        let pair = validate_terrain_pair(
            pair,
            &grids,
            &meshes,
            game_profile::capabilities().scanner_terrain,
        );
        let root = match crate::map_artifacts::compose_view_with_statuses(
            &core,
            pair.0.as_deref(),
            pair.1.as_deref(),
            &statuses,
        ) {
            Ok(root) => root,
            Err(error) => {
                self.map_error = Some(error);
                return;
            }
        };
        let Some(atlas) = &mut self.atlas else {
            return;
        };
        if atlas.map_data_root == root
            && atlas.selected_terrain_grids == pair.0
            && atlas.selected_terrain_mesh == pair.1
        {
            // Same pair re-selected after a reimport: reload in place.
            atlas.clear_profile_cache();
        } else if atlas.activate_cached_map_profile(ctx, &root) {
            atlas.selected_terrain_grids = pair.0.clone();
            atlas.selected_terrain_mesh = pair.1.clone();
            self.map3d.set_root(root);
            self.selected_terrain_grids = pair.0.clone();
            self.selected_terrain_mesh = pair.1.clone();
            self.terrain_selection_attempted = pair.clone();
            self.terrain_selection_failed = false;
            self.terrain_selection_explicit = explicit;
            self.map_error = None;
            crate::runtime_log::event(
                "map.profile.cache_hit",
                || serde_json::json!({"grids": pair.0, "mesh": pair.1}),
            );
            return;
        }
        let core_meta = atlas.meta.clone();
        let batches = atlas.batches.clone();
        let objects = atlas.objects.clone();
        let slots = atlas.slots.clone();
        let generation = self.map_load_generation.wrapping_add(1);
        self.map_load_generation = generation;
        self.pending_terrain_pair = Some(pair.clone());
        self.pending_terrain_explicit = explicit;
        crate::runtime_log::event("map.profile.select", || {
            serde_json::json!({
                "grids": pair.0,
                "mesh": pair.1,
                "root": root.display().to_string(),
                "loading": true,
            })
        });
        self.map_load_job = Some(crate::worker::spawn(ctx.clone(), move || {
            MapLoadResult::Profile {
                generation,
                pair,
                result: crate::map_profile_view::prepare_map_profile(
                    root, core_meta, batches, objects, slots,
                )
                .map(Box::new),
            }
        }));
    }
    /// An artifact changed. `id` may be an artifact id, a
    /// `kind:id` key, or "all"; reselection is validated either way.
    pub(crate) fn profile_changed(&mut self, ctx: &egui::Context, id: &str) {
        self.map_load_generation = self.map_load_generation.wrapping_add(1);
        self.map_load_job = None;
        self.pending_terrain_pair = None;
        self.data_manager.invalidate();
        if let Some(atlas) = &mut self.atlas {
            atlas.clear_profile_cache();
        }
        let core = storage::data_dir();
        let ((grids, meshes), statuses) = terrain_choices_with_statuses(&core);
        self.map_choices_generation = self.map_choices_generation.wrapping_add(1);
        self.map_choices_job = None;
        self.map_choices = Some((grids.clone(), meshes.clone()));
        let current = (
            self.selected_terrain_grids.clone(),
            self.selected_terrain_mesh.clone(),
        );
        let validated = validate_terrain_pair(
            current.clone(),
            &grids,
            &meshes,
            game_profile::capabilities().scanner_terrain,
        );
        let changed_id = id.rsplit(':').next().unwrap_or(id);
        let affects_selection = id == "all"
            || current.0.as_deref() == Some(changed_id)
            || current.1.as_deref() == Some(changed_id)
            || validated != current;
        let recover_default = validated.0.is_none()
            && validated.1.is_none()
            && ((current.0.is_some() || current.1.is_some())
                || self.terrain_selection_failed
                || !self.terrain_selection_explicit
                // Sole ready terrain left unselected auto-repairs
                // even over an explicit None/None; with multiple
                // ready choices a deliberate None is preserved.
                || sole_terrain_ready(&grids, &meshes));
        if validated != current || recover_default {
            let pair = if recover_default {
                default_terrain_pair(
                    &grids,
                    &meshes,
                    game_profile::capabilities().scanner_terrain,
                )
            } else {
                validated
            };
            let explicit = self.terrain_selection_explicit && !recover_default;
            self.select_terrain_pair_with_statuses(ctx, pair, explicit, Some(statuses));
            self.map3d.reload();
        } else if affects_selection {
            let explicit = self.terrain_selection_explicit;
            self.select_terrain_pair_with_statuses(ctx, current, explicit, Some(statuses));
            // A reimport can replace files under the same artifact id.
            self.map3d.reload();
        }
    }
    /// Terrain Grid + Terrain Mesh selectors for the shared map
    /// toolbar row; returns the chosen pair to apply after the panel.
    pub(crate) fn profile_toolbar_contents(&mut self, ui: &mut egui::Ui) -> TerrainPair {
        self.poll_map_choices();
        if self.map_choices.is_none() && self.map_choices_job.is_none() {
            self.refresh_map_choices(ui.ctx());
        }
        let choices_loading = self.map_choices.is_none();
        let (grid_choices, mesh_choices) = self.map_choices.clone().unwrap_or_default();
        let mut pair = self.pending_terrain_pair.clone().unwrap_or_else(|| {
            (
                self.selected_terrain_grids.clone(),
                self.selected_terrain_mesh.clone(),
            )
        });
        if self.pending_terrain_pair.is_some() {
            ui.spinner();
            ui.weak("Loading…");
        }
        if choices_loading {
            // No toolbar flash while choices load: the import
            // controls appear only once a real choice (or the
            // no-terrain recovery) is known.
            return pair;
        }
        let no_terrain = grid_choices.is_empty() && mesh_choices.is_empty();
        if no_terrain {
            // Recovery only: nothing imported yet.
            if ui.button("Manage Map Imports").clicked() {
                self.screen = AppScreen::ImportData;
            }
            return pair;
        }
        if !terrain_toolbar_needed(&grid_choices, &mesh_choices, &pair) {
            // Single ordinary import with the sole pair selected:
            // there is no choice to offer and the whole import
            // toolbar stays hidden. Further imports are reached
            // through Import Data. A sole pair that is not fully
            // selected falls through to the selectors below.
            return pair;
        }
        let original_pair = pair.clone();
        ui.label("Terrain Grid");
        egui::ComboBox::from_id_salt("selected_terrain_grids")
            .selected_text(
                pair.0
                    .as_deref()
                    .map(terrain_grids_label)
                    .unwrap_or_else(|| "None".into()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut pair.0, None, "None");
                for id in &grid_choices {
                    ui.selectable_value(&mut pair.0, Some(id.clone()), terrain_grids_label(id));
                }
            });
        if pair.0 != original_pair.0 {
            pair = terrain_pair_after_grid_selection(&original_pair, pair.0, &mesh_choices);
        }
        let original_pair = pair.clone();
        ui.label("Terrain Mesh");
        egui::ComboBox::from_id_salt("selected_terrain_mesh")
            .selected_text(
                pair.1
                    .as_deref()
                    .map(terrain_mesh_label)
                    .unwrap_or_else(|| "None".into()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut pair.1, None, "None");
                for id in &mesh_choices {
                    ui.selectable_value(&mut pair.1, Some(id.clone()), terrain_mesh_label(id));
                }
            });
        if pair.1 != original_pair.1 {
            pair = terrain_pair_after_mesh_selection(&original_pair, pair.1, &grid_choices);
        }
        if ui.button("Manage Map Imports").clicked() {
            self.screen = AppScreen::ImportData;
        }
        pair
    }
    fn map_toolbar_left(
        &mut self,
        ui: &mut egui::Ui,
        selected: &mut Option<TerrainPair>,
        manage_save: &mut bool,
    ) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = crate::ui_polish::MAP_TOOLBAR_SPACING;
            ui.add_space(crate::ui_polish::SPACE_XS);
            *selected = Some(self.profile_toolbar_contents(ui));
            if let Some(error) = &self.map_error {
                crate::ui_polish::error_label(ui, error);
            }
            if self.saves.snapshot_for_active().is_some() && self.saves.show_map_toolbar(ui.ctx()) {
                ui.separator();
                *manage_save = self.saves.map_toolbar_contents(ui);
            }
            if let Some(atlas) = &mut self.atlas
                && atlas.placing_site
            {
                ui.colored_label(crate::ui_polish::GOLD(), "Choose a base site on the map");
                if ui.button("Cancel").clicked() {
                    atlas.placing_site = false;
                }
            }
        });
    }
    /// One toolbar row for the map screens: map-import selector and
    /// save snapshot controls together instead of stacked bars.
    pub(crate) fn map_toolbar(&mut self, ctx: &egui::Context) {
        // The import selectors and Manage Map Imports show only
        // when there is an actual choice (more than one ready
        // Terrain Grid or Terrain Mesh), no terrain at all
        // (Manage as recovery), or a sole ready pair that is not
        // fully selected. After a single ordinary import the sole
        // pair is auto-selected and the toolbar hides; the save
        // snapshot controls (only with Show Map Toolbar on, so a
        // loaded save alone never leaves an empty bar),
        // placing-site cancel, loading and genuine errors still
        // show on their own when relevant. While
        // choices load nothing import-related renders, so the
        // toolbar never flashes in and out.
        self.poll_map_choices();
        if self.map_choices.is_none() && self.map_choices_job.is_none() {
            self.refresh_map_choices(ctx);
        }
        let pair = self.pending_terrain_pair.clone().unwrap_or_else(|| {
            (
                self.selected_terrain_grids.clone(),
                self.selected_terrain_mesh.clone(),
            )
        });
        let import_controls = self
            .map_choices
            .as_ref()
            .is_some_and(|(grids, meshes)| terrain_toolbar_needed(grids, meshes, &pair));
        let relevant = import_controls
            || self.pending_terrain_pair.is_some()
            || self.map_error.is_some()
            || (self.saves.snapshot_for_active().is_some() && self.saves.show_map_toolbar(ctx))
            || self.atlas.as_ref().is_some_and(|atlas| atlas.placing_site);
        if !relevant {
            return;
        }
        let mut selected = None;
        let mut manage_save = false;
        egui::TopBottomPanel::top("map_toolbar").show(ctx, |ui| {
            ui.spacing_mut().item_spacing = crate::ui_polish::MAP_TOOLBAR_SPACING;
            self.map_toolbar_left(ui, &mut selected, &mut manage_save);
        });
        if manage_save {
            self.screen = AppScreen::Saves;
        }
        if let Some(selected) = selected
            && selected
                != (
                    self.selected_terrain_grids.clone(),
                    self.selected_terrain_mesh.clone(),
                )
            && self.pending_terrain_pair.as_ref() != Some(&selected)
        {
            self.select_terrain_pair(ctx, selected);
        }
    }
    pub(crate) fn imports_running(&self) -> bool {
        self.setup_screen.is_running()
            || self.background_imports.iter().any(setup::Setup::is_running)
    }
    /// Work that must finish before the active game's screens can be
    /// replaced. Imports are deliberately absent: their Setup jobs
    /// move across the switch and keep running in their own game
    /// lane. Map loads, exports and data-manager deletions still
    /// belong to the outgoing screens, so they block switching.
    pub(crate) fn switching_busy(&self) -> bool {
        self.map3d.exports_busy() || self.data_manager.is_busy() || self.map_load_job.is_some()
    }
    /// Broader busy state for mutations/storage changes, where a
    /// running import for either game must still block.
    pub(crate) fn mutation_busy(&self) -> bool {
        self.imports_running() || self.switching_busy()
    }
    pub(crate) fn switch_game(
        &mut self,
        ctx: &egui::Context,
        game: game_profile::Game,
        gl: Option<&eframe::glow::Context>,
    ) {
        if game == game_profile::active() || self.switching_busy() {
            return;
        }
        if let Err(error) = self
            .base_planner
            .checkpoint_workspace()
            .and_then(|_| game_profile::select(game))
        {
            self.map_error = Some(format!("Cannot switch game: {error}"));
            return;
        }
        // Move import jobs out before replacing the app. Only jobs
        // with activity are preserved; an idle setup form belongs to
        // the outgoing game and is dropped, so repeated switching
        // cannot accumulate setup pages, channels or log buffers.
        // The current setup is preserved only when it has activity,
        // exactly like a background job.
        let background_imports = std::mem::take(&mut self.background_imports);
        let current_setup = std::mem::replace(
            &mut self.setup_screen,
            setup::Setup::first_import_for(game_profile::active(), None),
        );
        let preserved_imports = take_preserved_imports(current_setup, background_imports);
        let mut changed_games = std::mem::take(&mut self.changed_games);
        changed_games.remove(&game);
        // Flush the old profile before changing any path resolution. Keep the
        // eframe runner and root viewport; only replace their application state.
        // This is not app exit: running imports must not be cancelled.
        self.persist_for_switch(gl);
        self.encyclopedia.stop_audio();
        self.events.stop_audio();
        game_profile::activate(game);
        #[cfg(test)]
        {
            *self = Self::from_context(ctx);
        }
        #[cfg(not(test))]
        {
            *self = Self::from_context_async(ctx);
        }
        // The fresh app already landed for the newly active game:
        // no imported dataset means its first-import setup screen
        // is showing, and a game with data lands on its normal
        // screen. Do not override that landing here. Preserved jobs
        // move by value, never clones, so each receiver, cancel
        // flag and capped log buffer has exactly one owner.
        self.background_imports = preserved_imports;
        self.changed_games = changed_games;
        self.show_debug_import_menu = false;
        if self.show_setup_screen
            && let Some(mut running) = take_running_import_for(game, &mut self.background_imports)
        {
            // An import for this game is already running or queued:
            // show its progress on the setup screen instead of a
            // fresh first-import form that could start a duplicate.
            // The replaced idle form is dropped, not backgrounded.
            // Other jobs, including queued jobs for this game and
            // any job for the other game, stay in the background.
            running.back_requested = false;
            running.mesh_depth_feature = self.unfinished.mesh_depth;
            self.setup_screen = running;
        }
        // Bound retained finished jobs now, not only on the next
        // poll: running and queued jobs are never pruned.
        self.prune_finished_imports();
        ctx.request_repaint();
    }
    fn persist_for_switch(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(atlas) = &mut self.atlas {
            eframe::App::on_exit(atlas, gl);
        }
        if let Some(gl) = gl {
            self.map3d.destroy(gl);
            self.base_planner.destroy(gl);
        }
        self.crafting.save();
        self.base_planner.checkpoint_if_resumed();
        // A Colour Depth or Biome Map toggle in the final frame
        // writes shared state before the next sync; persist it so
        // a game switch keeps the applied and previous depth
        // parameters.
        let shared = maps::depth_params();
        let shared_previous = maps::previous_depth_params();
        if shared != self.debug.depth || shared_previous != self.debug.depth_previous {
            self.debug.depth = shared;
            self.debug.depth_previous = shared_previous;
            self.debug.save(&setup::app_dir());
        }
        self.save_preferences();
        persistence::report_errors();
    }
    pub(crate) fn restart(&mut self, ctx: &egui::Context) {
        // Persist state before the replacement process reads it.
        eframe::App::on_exit(self, None);
        match crate::relaunch::launch() {
            Ok(_) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(error) => self.map_error = Some(format!("Cannot restart Atlas: {error}")),
        }
    }

    pub(crate) fn settings(&mut self, ctx: &egui::Context) {
        let busy = self.mutation_busy();
        let mut restart = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_polish::sidebar_scroll(ui, "settings-scroll", |ui| {
            ui.set_max_width(ui.available_width().min(crate::ui_polish::READING_MAX_WIDTH));
            crate::ui_polish::page_header(ui, "Settings");
                // Every group is the same style of section. Appearance
                // comes first, with Theme at its top, and is open by
                // default; the rest are closed. Expand/Collapse all
                // overrides for one frame.
                let mut sections_open = None;
                crate::ui_polish::expand_collapse_all(ui, &mut sections_open);
                ui.add_space(crate::ui_polish::SPACE_LG);
                crate::ui_polish::collapsing_section_state(
                    ui,
                    "settings-appearance",
                    "Appearance",
                    true,
                    sections_open,
                    |ui| {
                        if crate::ui_polish::theme_picker(
                            ui,
                            &mut self.theme_name,
                            &mut self.theme_dark,
                        ) {
                            apply_theme(ctx, self.text_size, self.theme_name, self.theme_dark);
                            self.save_preferences();
                        }
                        if ui.checkbox(&mut self.wrap_list_entries, "Wrap List Entry Text").hover_text_once("Wrap long list entries onto more lines instead of truncating them. Taller entries help; see List Entry Size.").changed() {
                            crate::ui_polish::set_list_entry_options(self.wrap_list_entries, self.list_entry_scale);
                            self.save_preferences();
                        }
                        if ui
                            .checkbox(&mut self.hide_game_switcher, "Hide Game Switcher")
                            .changed()
                        {
                            game_profile::set_switcher_hidden(self.hide_game_switcher);
                            self.save_preferences();
                        }
                        if ui
                            .checkbox(&mut self.trim_map_edge, "Trim Map Edge")
                            .hover_text_once("Cut off terrain texture and mesh outside the world, crater or void edge.")
                            .changed()
                        {
                            if let Some(atlas) = &mut self.atlas {
                                atlas.trim_map_edge = self.trim_map_edge;
                            }
                            self.save_preferences();
                        }
                        crate::ui_polish::slider(
                            ui,
                            egui::Slider::new(&mut self.marker_scale, 0.5..=3.0)
                                .text("Map Marker Size")
                                .suffix("×"),
                            "Map Marker Size",
                            "3.00×",
                        );
                        let mut biome_shading_percent = self.biome_shading * 100.0;
                        if crate::ui_polish::slider(
                            ui,
                            egui::Slider::new(&mut biome_shading_percent, 0.0..=100.0)
                                .step_by(1.0)
                                .text("Biome Shading")
                                .suffix("%"),
                            "Biome Shading",
                            "100%",
                        )
                        .changed()
                        {
                            self.biome_shading =
                                maps::sanitize_biome_shading(biome_shading_percent / 100.0);
                            maps::set_biome_shading(self.biome_shading);
                            self.save_preferences();
                        }
                        if crate::ui_polish::slider(ui, egui::Slider::new(&mut self.list_entry_scale, 0.75..=1.75).text("List Entry Size").suffix("×"), "List Entry Size", "1.75×").changed() {
                            crate::ui_polish::set_list_entry_options(self.wrap_list_entries, self.list_entry_scale);
                            self.save_preferences();
                        }
                        if crate::ui_polish::slider(
                            ui,
                            egui::Slider::new(&mut self.text_size, 14.0..=26.0)
                                .step_by(1.0)
                                .text("Text Size"),
                            "Text Size",
                            "26",
                        )
                        .changed()
                        {
                            apply_atlas_theme(ctx, self.text_size);
                        }
                    },
                );
                crate::ui_polish::collapsing_section_state(
                    ui,
                    "settings-storage",
                    "Import Data Storage",
                    false,
                    sections_open,
                    |ui| {
                        restart = self.storage.ui(ui, busy);
                    },
                );
                crate::ui_polish::collapsing_section_state(
                    ui,
                    "settings-object-info",
                    "Object Information",
                    false,
                    sections_open,
                    |ui| {
                        ui.checkbox(&mut self.display.tech_name, "Show Internal Name");
                        ui.checkbox(&mut self.display.tech_id, "Show Internal ID");
                        ui.checkbox(&mut self.display.prefab_info, "Show Prefab Information");
                        ui.checkbox(&mut self.display.file_paths, "Show Object File Paths");
                    },
                );
                crate::ui_polish::collapsing_section_state(
                    ui,
                    "settings-keybinds",
                    "Keybinds",
                    false,
                    sections_open,
                    |ui| {
                        let mut groups = vec![
                            ("General", &[("Ctrl/Cmd+K", "Global search"), ("Ctrl/Cmd+F", "Focus search"), ("Escape", "Clear search, cancel dialog or tool"), ("Ctrl/Cmd+1 to 9", "Switch tab"), ("Ctrl/Cmd+Tab", "Next tab"), ("Ctrl/Cmd+Shift+Tab", "Previous tab")][..]),
                            ("Base Planning", &[("Ctrl/Cmd+Z", "Undo"), ("Ctrl/Cmd+Y", "Redo"), ("Ctrl/Cmd+Shift+Z", "Redo"), ("Ctrl/Cmd+C / X / V", "Copy, cut, paste"), ("Delete / Backspace", "Remove selected"), ("Up / Down", "Change base level"), ("R", "Rotate placement")][..]),
                        ];
                        if self.unfinished.map_3d {
                            groups.push((
                                "3D Map",
                                &[("W A S D", "Move camera"), ("Space / C", "Move up / down")][..],
                            ));
                        }
                        for (group, binds) in groups {
                            ui.strong(group);
                            crate::ui_polish::stat_grid(ui, ("keybinds", group), |ui| {
                                for (keys, action) in binds {
                                    ui.label(egui::RichText::new(*keys).monospace().strong());
                                    ui.label(*action);
                                    ui.end_row();
                                }
                            });
                            ui.add_space(crate::ui_polish::SPACE_SM);
                        }
                    },
                );
                crate::ui_polish::collapsing_section_state(
                    ui,
                    "settings-unfinished",
                    "Unfinished",
                    false,
                    sections_open,
                    |ui| {
                        if game_profile::capabilities().map_3d {
                            ui.checkbox(&mut self.unfinished.map_3d, "3D Map");
                        }
                        if game_profile::capabilities().object_renders {
                            ui.checkbox(&mut self.unfinished.object_renders, "Object Renders");
                        }
                        ui.checkbox(&mut self.unfinished.alien_arches, "Precursor Arches");
                        // Brine pools are a Subnautica-only section;
                        // Below Zero never offers the import or the
                        // overlay.
                        if game_profile::active() == game_profile::Game::Subnautica {
                            ui.checkbox(&mut self.unfinished.brine_pools, "Brine Pools");
                        }
                        ui.checkbox(
                            &mut self.unfinished.blueprint_fragments,
                            "Blueprint Fragments",
                        );
                        if ui
                            .checkbox(&mut self.unfinished.progression, "Progression")
                            .hover_text_once("Show Progression in Tools. Events keep importing either way.")
                            .changed()
                            && !self.unfinished.progression
                            && self.companion.view == companion::View::Timeline
                        {
                            self.companion.view = companion::View::Completion;
                        }
                        if ui
                            .checkbox(&mut self.unfinished.mesh_depth, "Mesh Depth")
                            .hover_text_once("Show Mesh Depth in Map Options and Import Data. Surface depth is shaded from an imported mesh sidecar instead of the height grid.")
                            .changed()
                            && !self.unfinished.mesh_depth
                        {
                            // Turning the feature off tears down mesh
                            // shading immediately; the height grid
                            // takes over and no controls stay hidden
                            // while mesh heights are in use.
                            if let Some(atlas) = &mut self.atlas {
                                atlas.mesh_depth_enabled = false;
                                atlas.mesh_depth_gpu_enabled = false;
                                atlas.mesh_depth_gpu_status =
                                    crate::map_screen::MeshDepthGpuStatus::Idle;
                                atlas.refresh_mesh_depth();
                            }
                        }
                        if ui
                            .add_enabled(
                                self.unfinished.mesh_depth,
                                egui::Checkbox::new(
                                    &mut self.unfinished.mesh_depth_gpu,
                                    "Mesh Depth GPU",
                                ),
                            )
                            .hover_text_once("Prototype: shade the desktop 2D surface Depth Map from the terrain mesh on the GPU at viewport resolution, without a sidecar. Falls back to the sidecar, then the height grid. Export and the web map are unchanged.")
                            .changed()
                            && !self.unfinished.mesh_depth_gpu
                            && let Some(atlas) = &mut self.atlas
                        {
                            // Immediate fallback: do not wait for
                            // the per-frame sync to stop GPU shading.
                            atlas.mesh_depth_gpu_enabled = false;
                            atlas.mesh_depth_gpu_status =
                                crate::map_screen::MeshDepthGpuStatus::Idle;
                        }
                        ui.checkbox(
                            &mut self.unfinished.show_object_filter_list,
                            "Show Object Filter List",
                        );
                        if ui
                            .checkbox(&mut self.show_temperature, "Temperature")
                            .hover_text_once("Show the Temperature section under the map options. Turning this off also turns the temperature overlay off.")
                            .changed()
                            && !self.show_temperature
                            && let Some(atlas) = &mut self.atlas
                        {
                            atlas.planning.disable_temperature();
                        }
                    },
                );
                crate::ui_polish::collapsing_section_state(
                    ui,
                    "settings-debug",
                    "Debug",
                    false,
                    sections_open,
                    |ui| {
                        // Checkboxes grouped first, then buttons
                        // and selectors grouped (Settings ordering).
                        let mut changed = false;
                        changed |= ui
                            .checkbox(&mut self.debug.resource_monitor, "Resource Monitor")
                            .hover_text_once("Floating window with CPU, memory, GPU and disk usage.")
                            .changed();
                        changed |= ui
                            .checkbox(&mut self.debug.small_export_sections, "Smaller Export Sections")
                            .hover_text_once("Render PNG exports in smaller sections so completed parts appear in the export preview sooner. Overlapping terrain meshes are rendered more often, so the export can take longer overall.")
                            .changed();
                        changed |= ui
                            .checkbox(
                                &mut self.debug.encyclopedia_curve_previews,
                                "Encyclopedia Curve Previews",
                            )
                            .hover_text_once("Show debug graphs for serialized animation curves in PDA and Object Reference details.")
                            .changed();
                        changed |= ui
                            .checkbox(&mut self.debug.show_counts, "Show Counts")
                            .hover_text_once("Show object and spawn slot counts in the map footer and Display panel.")
                            .changed();
                        if ui
                            .checkbox(
                                &mut self.debug.nearest_neighbour_map,
                                "Nearest Neighbour Map",
                            )
                            .hover_text_once("Sample the map terrain with nearest neighbour instead of smoothing, so imported raster cells have hard pixel edges. Map viewport only; PNG export and the web map are unchanged.")
                            .changed()
                        {
                            changed = true;
                            maps::set_nearest_neighbour_map(self.debug.nearest_neighbour_map);
                        }
                        changed |= ui
                            .checkbox(&mut self.debug.prefer_ids, "Prefer IDs")
                            .hover_text_once("Use TechType or internal IDs and names instead of titles in list items and entries where available. Numeric IDs are shown in [brackets].")
                            .changed();
                        changed |= ui
                            .checkbox(
                                &mut self.debug.test_area.show_button,
                                "Show Test Area Button",
                            )
                            .changed();
                        if ui
                            .checkbox(
                                &mut self.debug.show_only_unused_enabled,
                                "Enable Show Only Unused",
                            )
                            .hover_text_once("Show a Show Only Unused filter in Encyclopedia, Crafting, Blueprints and Power Generation fuel lists, and a Show Only Unregistered filter in Commands. Turning this off clears any active only-unused or only-unregistered filter.")
                            .changed()
                        {
                            changed = true;
                            if !self.debug.show_only_unused_enabled {
                                self.encyclopedia.clear_show_only_unused();
                                self.crafting.clear_show_only_unused();
                                self.planning_tools.clear_show_only_unused();
                                self.companion.clear_show_only_unregistered();
                            }
                        }
                        changed |= ui
                            .checkbox(
                                &mut self.debug.floor_plan_debug_toggles,
                                "Floor Plan Debug Toggles",
                            )
                            .hover_text_once("Show Join Bridges, Join Collars and Vertical Diamonds toggles in the expanded Base Planner floor plan. Bridges and diamonds are off by default everywhere; turning this off resets them to off and collars to on.")
                            .changed();
                        if ui
                            .checkbox(&mut self.unfinished.mcp, "MCP")
                            .changed()
                            && !self.unfinished.mcp
                        {
                            // Hiding the MCP settings also stops MCP,
                            // so nothing keeps running behind hidden controls.
                            self.ai_control.enabled = false;
                            self.ai_control.allow_changes = false;
                            self.ai_control.save();
                        }
                        if self.unfinished.mcp {
                            crate::ui_polish::collapsing_header(ui, "MCP")
                                .id_salt("settings-mcp")
                                .default_open(false)
                                .show(ui, |ui| {
                                    let mut mcp_changed = ui
                                        .checkbox(
                                            &mut self.ai_control.enabled,
                                            "Enable Local MCP",
                                        )
                                        .changed();
                                    let allow = ui.add_enabled(
                                        self.ai_control.enabled,
                                        egui::Checkbox::new(
                                            &mut self.ai_control.allow_changes,
                                            "Allow Changes",
                                        ),
                                    );
                                    if !self.ai_control.enabled {
                                        allow
                                            .clone()
                                            .disabled_hover_text_once("Enable MCP first.");
                                    } else {
                                        allow.clone().hover_text_once(
                                            "Allow changes to plans, markers, settings and imports.",
                                        );
                                    }
                                    mcp_changed |= allow.changed();
                                    if mcp_changed {
                                        self.ai_control.save();
                                    }
                                    ui.label(&self.ai_control_status);
                                    ui.weak("Client: Atlas --mcp");
                                    if ui.button("Copy MCP Configuration").clicked()
                                        && let Ok(exe) = std::env::current_exe()
                                    {
                                        ui.ctx().copy_text(serde_json::json!({"mcpServers":{"atlas":{"command":exe,"args":["--mcp"],"env":{"ATLAS_HOME":setup::app_dir()}}}}).to_string());
                                    }
                                });
                        }
                        if self.debug.small_export_sections {
                            ui.colored_label(
                                crate::ui_polish::GOLD(),
                                "Smaller sections update the preview sooner, but overlapping terrain meshes are rendered more often, so total export time can increase.",
                            );
                        }
                        let log_path = self.debug.log_path(&setup::app_dir());
                        if ui
                            .checkbox(&mut self.debug.runtime_log, "Runtime Log")
                            .hover_text_once("Write structured diagnostics to atlas-runtime.log. Launching with --log turns this on and keeps it on for later launches.")
                            .changed()
                        {
                            changed = true;
                            let on = crate::runtime_log::set_enabled(
                                self.debug.runtime_log,
                                &log_path,
                            );
                            self.debug_status = if self.debug.runtime_log && !on {
                                format!("Could not open {}", log_path.display())
                            } else if on {
                                format!("Logging to {}", log_path.display())
                            } else {
                                "Runtime log off.".into()
                            };
                            if on {
                                crate::runtime_log::event("debug.runtime_log", || {
                                    serde_json::json!({"enabled": true, "source": "settings"})
                                });
                            }
                        }
                        crate::ui_polish::path_label(ui, &log_path.display().to_string());
                        if !self.debug_status.is_empty() {
                            ui.weak(&self.debug_status);
                        }
                        if ui.button("Show Setup Screen").clicked() {
                            self.show_setup_from_debug();
                        }
                        if ui.button("Show Debug Import Menu").clicked() {
                            self.debug_import_menu.refresh();
                            self.show_debug_import_menu = true;
                        }
                        if ui.button("Open Log Folder").clicked()
                            && let Some(folder) = log_path.parent()
                        {
                            let _ = std::fs::create_dir_all(folder);
                            debug::open_folder(folder);
                        }
                        // Explicit measured size: this row sits between
                        // a wrapping log path and a wrapping control
                        // row inside an auto-fitting section, and must
                        // always reserve its own height rather than
                        // being clipped or overlapped by either.
                        let depth_button_width =
                            crate::ui_polish::button_width(ui, "Depth Map Settings")
                                .min(ui.available_width());
                        if ui
                            .add_sized(
                                [
                                    depth_button_width,
                                    crate::ui_polish::row_height(ui)
                                        / crate::ui_polish::list_entry_scale(),
                                ],
                                egui::Button::new("Depth Map Settings")
                                    .wrap_mode(egui::TextWrapMode::Extend),
                            )
                            .clicked()
                        {
                            self.depth_window_open = true;
                        }
                        crate::ui_polish::button_group(ui, |ui| {
                            crate::ui_polish::field_label(ui, "Export Progress View")
                                .hover_text_once("Minimal shows the current section over the live preview. Full also renders the preview at higher resolution with the section grid and coordinates; the resolution is decided when an export is queued.");
                            for mode in [
                                debug::ExportPreviewDebug::Off,
                                debug::ExportPreviewDebug::Minimal,
                                debug::ExportPreviewDebug::Full,
                            ] {
                                changed |= ui
                                    .selectable_value(&mut self.debug.export_view, mode, mode.label())
                                    .changed();
                            }
                        });
                        crate::ui_polish::button_group(ui, |ui| {
                            crate::ui_polish::field_label(ui, "Map Render Debug");
                            for mode in [
                                debug::MapRenderDebug::Off,
                                debug::MapRenderDebug::Minimal,
                                debug::MapRenderDebug::Full,
                            ] {
                                changed |= ui
                                    .selectable_value(&mut self.debug.map_render, mode, mode.label())
                                    .changed();
                            }
                        });
                        // Test Area framing controls only matter
                        // while its map button is shown.
                        if self.debug.test_area.show_button {
                            crate::ui_polish::button_group(ui, |ui| {
                                crate::ui_polish::field_label(ui, "Centre X");
                                changed |= ui
                                    .add(
                                        egui::DragValue::new(
                                            &mut self.debug.test_area.centre_x,
                                        )
                                        .range(-10_000.0..=10_000.0)
                                        .speed(1.0)
                                        .max_decimals(1),
                                    )
                                    .changed();
                                crate::ui_polish::field_label(ui, "Centre Z");
                                changed |= ui
                                    .add(
                                        egui::DragValue::new(
                                            &mut self.debug.test_area.centre_z,
                                        )
                                        .range(-10_000.0..=10_000.0)
                                        .speed(1.0)
                                        .max_decimals(1),
                                    )
                                    .changed();
                                crate::ui_polish::field_label(ui, "Radius");
                                changed |= ui
                                    .add(
                                        egui::DragValue::new(&mut self.debug.test_area.radius)
                                            .range(15.0..=5_000.0)
                                            .speed(1.0)
                                            .max_decimals(1)
                                            .suffix(" m"),
                                    )
                                    .changed();
                                if ui.button("Reset Test Area").clicked() {
                                    self.debug.test_area.reset_values();
                                    changed = true;
                                }
                            });
                        }
                        if changed {
                            self.debug.test_area.sanitise();
                        }
                        crate::ui_polish::button_group(ui, |ui| {
                            crate::ui_polish::field_label(ui, "Web Map")
                                .hover_text_once("Serve the 2D map in your browser from the imported map data, on this computer only. No terrain textures, object models or save data.");
                            // A dead accept loop must not leave a live-looking URL behind.
                            let web_map_failure =
                                self.web_map.as_ref().and_then(|server| server.failure());
                            if let Some(failure) = web_map_failure {
                                self.web_map = None;
                                self.debug_status = format!("Web map stopped: {failure}");
                            }
                            if self.web_map.is_none() {
                                if ui.button("Start Web Map").clicked() {
                                    // Grids only: compose a view with
                                    // no mesh, textures or Mesh Depth.
                                    let web_root = match &self.selected_terrain_grids {
                                        Some(grids) => crate::map_artifacts::compose_view(
                                            &storage::data_dir(),
                                            Some(grids),
                                            None,
                                        ),
                                        None => Err("No Terrain Grid".into()),
                                    };
                                    match web_root
                                        .and_then(crate::web_map::Server::start)
                                    {
                                        Ok(server) => {
                                            self.debug_status =
                                                format!("Web map running at {}", server.url());
                                            self.web_map = Some(server);
                                        }
                                        Err(error) => {
                                            self.debug_status =
                                                format!("Web map could not start: {error}");
                                        }
                                    }
                                }
                            } else {
                                if ui.button("Stop Web Map").clicked() {
                                    self.web_map = None;
                                    self.debug_status = "Web map stopped.".into();
                                }
                                if ui.button("Open Web Map").clicked()
                                    && let Some(server) = &self.web_map
                                {
                                    server.open_in_browser();
                                }
                                if ui.button("Copy Web Map URL").clicked()
                                    && let Some(server) = &self.web_map
                                {
                                    ui.ctx().copy_text(server.url().to_owned());
                                    self.debug_status = "Web map URL copied.".into();
                                }
                            }
                        });
                        if let Some(server) = &self.web_map {
                            ui.weak(server.url());
                        }
                        if ui.button("Copy Debug Summary").clicked() {
                            ui.ctx().copy_text(format!(
                                "Atlas {}\nGame: {}\nResource Monitor: {}\nSmaller Export Sections: {}\nEncyclopedia Curve Previews: {}\nEnable Show Only Unused: {}\nPrefer IDs: {}\nRuntime Log: {} ({})\nExport Progress View: {}\nMap Render Debug: {}\nApp folder: {}\nTerrain Grid: {}\nTerrain Mesh: {}",
                                env!("CARGO_PKG_VERSION"),
                                game_profile::active().label(),
                                self.debug.resource_monitor,
                                self.debug.small_export_sections,
                                self.debug.encyclopedia_curve_previews,
                                self.debug.show_only_unused_enabled,
                                self.debug.prefer_ids,
                                self.debug.runtime_log,
                                log_path.display(),
                                self.debug.export_view.label(),
                                self.debug.map_render.label(),
                                setup::app_dir().display(),
                                self.selected_terrain_grids.as_deref().unwrap_or("None"),
                                self.selected_terrain_mesh.as_deref().unwrap_or("None"),
                            ));
                            self.debug_status = "Debug summary copied.".into();
                        }
                        if changed {
                            self.debug.save(&setup::app_dir());
                        }
                    },
                );
                crate::ui_polish::collapsing_section_state(
                    ui,
                    "settings-about",
                    "About",
                    false,
                    sections_open,
                    |ui| {
                        crate::ui_polish::card(ui, |ui| {
                            ui.strong(format!("Atlas {}", env!("CARGO_PKG_VERSION")));
                            ui.label("MIT Licence");
                        });
                    },
                );
            });
        });
        if restart {
            self.restart(ctx);
        }
    }

    pub(crate) fn go_to_screen(&mut self, screen: AppScreen) {
        self.screen = screen;
        self.show_setup_screen = false;
        self.show_debug_import_menu = false;
        if self.screen != AppScreen::Map
            && let Some(atlas) = &mut self.atlas
        {
            atlas.placing_site = false;
        }
    }
    pub(crate) fn navigation_tab(&mut self, ui: &mut egui::Ui, screen: AppScreen, name: &str) {
        if ui
            .selectable_value(&mut self.screen, screen, name)
            .clicked()
        {
            let screen = self.screen;
            self.go_to_screen(screen);
        }
    }
    /// Ctrl/Cmd+1..9 jumps to a tab left to right; Ctrl/Cmd+Tab and
    /// Ctrl/Cmd+Shift+Tab cycle. Listed in Settings > Keybinds.
    fn tab_keyboard(&mut self, ctx: &egui::Context) {
        let mut screens: Vec<AppScreen> =
            primary_tabs(game_profile::active(), self.unfinished.map_3d)
                .map(|(screen, _)| screen)
                .collect();
        screens.push(AppScreen::ImportData);
        if game_profile::capabilities().save_files {
            screens.push(AppScreen::Saves);
        }
        screens.push(AppScreen::Settings);
        let digits = [
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
        ];
        for (index, key) in digits.into_iter().enumerate() {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key)) {
                if let Some(screen) = screens.get(index) {
                    self.go_to_screen(*screen);
                }
                return;
            }
        }
        let backwards = ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::Tab,
            )
        });
        let forwards = !backwards
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Tab));
        if backwards || forwards {
            let current = screens
                .iter()
                .position(|screen| *screen == self.screen)
                .unwrap_or(0);
            let next = if forwards {
                (current + 1) % screens.len()
            } else {
                (current + screens.len() - 1) % screens.len()
            };
            self.go_to_screen(screens[next]);
        }
    }
    fn rerender_depth(&mut self, ctx: &egui::Context, params: maps::DepthParams) {
        // Exactly one necessary pass: the visible layer only.
        // Other layers and the floating-island alternate keep their
        // old parameter stamp and rerender once when shown.
        if let Some(atlas) = &mut self.atlas {
            let meta = atlas.meta.clone();
            let index = atlas.layer.index();
            if let Some(view) = atlas.maps.get_mut(index) {
                view.rerender_depth(ctx, &meta, params);
            }
        }
    }
    /// Manual Refresh is the only path that applies pending Debug
    /// depth edits. Applying a colour value turns Colour Depth on
    /// and Biome Map off, remembering the parameters it replaced;
    /// applying a non-colour preset or custom value turns Colour
    /// Depth off, keeps that explicit choice, leaves Biome Map as
    /// it is, and records it as the previous parameters.
    fn apply_depth_params(&mut self, ctx: &egui::Context, params: maps::DepthParams) {
        let biome_map = self.atlas.as_ref().is_some_and(|atlas| atlas.biome_map);
        let mut state =
            maps::ColourDepthState::new(biome_map, self.debug.depth, self.debug.depth_previous);
        state.apply_params(params);
        let params = state.params;
        let changed = self.debug.depth != params || self.debug.depth_previous != state.previous;
        if changed {
            self.debug.depth = params;
            self.debug.depth_previous = state.previous;
            self.debug.save(&setup::app_dir());
        }
        let shared_previous_changed = maps::set_previous_depth_params(state.previous);
        let shared_changed = maps::set_depth_params(params);
        if let Some(atlas) = &mut self.atlas {
            atlas.biome_map = state.biome_map;
            if params.depth_colouring {
                atlas.depth_view = true;
            }
            atlas.dirty = true;
        }
        self.depth_pending = Some(params);
        if changed || shared_changed || shared_previous_changed {
            self.rerender_depth(ctx, params);
        }
    }
    fn sync_depth_params(&mut self, ctx: &egui::Context) {
        // The Map Options and global search Colour Depth and Biome
        // Map toggles write the shared state. Adopt it once,
        // persisting the applied and previous parameters and
        // preserving any separate unapplied Debug edits.
        let shared = maps::depth_params();
        let shared_previous = maps::previous_depth_params();
        if shared != self.debug.depth || shared_previous != self.debug.depth_previous {
            let previous = self.debug.depth;
            self.debug.depth = shared;
            self.debug.depth_previous = shared_previous;
            self.debug.save(&setup::app_dir());
            if let Some(atlas) = &mut self.atlas {
                if shared.depth_colouring {
                    atlas.biome_map = false;
                }
                atlas.dirty = true;
            }
            if self.depth_pending.is_none_or(|pending| pending == previous) {
                self.depth_pending = Some(shared);
            }
            self.rerender_depth(ctx, shared);
        }
    }
    fn depth_debug_window(&mut self, ctx: &egui::Context) {
        if !self.depth_window_open {
            return;
        }
        let mut open = true;
        let mut params = self.depth_pending.unwrap_or(self.debug.depth);
        let mut changed = false;
        let mut refresh = false;
        crate::ui_polish::dialog_window(
            ctx,
            "Depth Map Settings",
            Some(&mut open),
            crate::ui_polish::DialogOptions::default()
                .resizable()
                .default_size([360.0, 640.0]),
            |ui| {
                crate::ui_polish::button_group(ui, |ui| {
                    for preset in maps::DepthPreset::ALL {
                        if ui
                            .selectable_label(params.preset() == preset, preset.label())
                            .clicked()
                        {
                            params = preset.params();
                            changed = true;
                        }
                    }
                    if ui.button("Reset").clicked() {
                        params = maps::DepthParams::default();
                        changed = true;
                    }
                });
                ui.label(format!("Preset: {}", params.preset().label()));
                ui.horizontal(|ui| {
                    let unapplied = depth_unapplied(self.debug.depth, Some(params));
                    if ui
                        .add_enabled(unapplied, egui::Button::new("Refresh"))
                        .clicked()
                    {
                        refresh = true;
                    }
                    ui.label(if unapplied {
                        "Unapplied changes"
                    } else {
                        "Applied"
                    });
                });
                ui.separator();
                crate::ui_polish::vertical_scroll_area()
                    .id_salt("depth-map-settings")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            changed |= ui.checkbox(&mut params.hillshade, "Hillshade").changed();
                            changed |= ui
                                .checkbox(&mut params.local_relief, "Local Relief")
                                .changed();
                            changed |= ui.checkbox(&mut params.depth_tone, "Depth Tone").changed();
                            changed |= ui
                                .checkbox(&mut params.invert_depth, "Invert Depth")
                                .changed();
                            changed |= ui.checkbox(&mut params.neutral, "Neutral").changed();
                            changed |= ui
                                .checkbox(&mut params.void_exclusion, "Void Exclusion")
                                .changed();
                            changed |= ui
                                .checkbox(&mut params.depth_colouring, "Depth Colouring")
                                .changed();
                            changed |= ui
                                .checkbox(&mut params.depth_legend, "Depth Legend")
                                .changed();
                        });
                        ui.separator();
                        let mut slider =
                            |ui: &mut egui::Ui,
                             label: &str,
                             value: &mut f32,
                             range: std::ops::RangeInclusive<f32>| {
                                ui.label(label);
                                changed |= ui.add(egui::Slider::new(value, range)).changed();
                            };
                        slider(
                            ui,
                            "Ramp Minimum Coord Y",
                            &mut params.depth_colour_min_y,
                            -2500.0..=0.0,
                        );
                        slider(
                            ui,
                            "Ramp Maximum Coord Y",
                            &mut params.depth_colour_max_y,
                            0.0..=500.0,
                        );
                        slider(
                            ui,
                            "Contour Strength",
                            &mut params.contour_strength,
                            0.0..=1.0,
                        );
                        slider(
                            ui,
                            "Contour Interval",
                            &mut params.contour_interval,
                            1.0..=200.0,
                        );
                        slider(
                            ui,
                            "Relief Strength",
                            &mut params.relief_strength,
                            0.0..=3.0,
                        );
                        slider(ui, "Ambient Fill", &mut params.ambient_fill, 0.0..=1.0);
                        slider(
                            ui,
                            "Light Direction",
                            &mut params.light_azimuth,
                            -180.0..=180.0,
                        );
                        slider(ui, "Light Height", &mut params.light_height, 0.05..=0.99);
                        slider(ui, "Fine Radius", &mut params.fine_radius, 0.5..=64.0);
                        slider(ui, "Fine Weight", &mut params.fine_weight, 0.0..=1.0);
                        slider(ui, "Broad Radius", &mut params.broad_radius, 0.5..=128.0);
                        slider(ui, "Broad Weight", &mut params.broad_weight, 0.0..=1.0);
                        slider(ui, "Local Radius", &mut params.local_radius, 0.5..=128.0);
                        slider(ui, "Local Strength", &mut params.local_strength, 0.0..=4.0);
                        slider(ui, "Local Minimum", &mut params.local_min, -0.5..=0.0);
                        slider(ui, "Local Maximum", &mut params.local_max, 0.0..=0.5);
                        slider(
                            ui,
                            "Occlusion Radius",
                            &mut params.occlusion_radius,
                            8.0..=512.0,
                        );
                        slider(
                            ui,
                            "Occlusion Strength",
                            &mut params.occlusion_strength,
                            0.0..=1.5,
                        );
                        slider(
                            ui,
                            "Occlusion Power",
                            &mut params.occlusion_power,
                            0.25..=3.0,
                        );
                        slider(ui, "Depth Strength", &mut params.depth_strength, 0.0..=1.0);
                        slider(ui, "Depth Curve", &mut params.depth_curve, 1.0..=1000.0);
                        slider(ui, "Depth Exponent", &mut params.depth_exponent, 0.2..=4.0);
                        slider(
                            ui,
                            "Minimum Brightness",
                            &mut params.min_brightness,
                            0.0..=1.0,
                        );
                        slider(
                            ui,
                            "Maximum Brightness",
                            &mut params.max_brightness,
                            0.0..=1.0,
                        );
                        slider(ui, "Black Point", &mut params.black_point, 0.0..=0.9);
                        slider(ui, "White Point", &mut params.white_point, 0.1..=1.0);
                        slider(ui, "Contrast", &mut params.contrast, 0.1..=3.0);
                        slider(ui, "Gamma", &mut params.gamma, 0.1..=3.0);
                        slider(
                            ui,
                            "Highlight Rolloff",
                            &mut params.highlight_rolloff,
                            0.0..=2.0,
                        );
                        slider(
                            ui,
                            "Pigment Strength",
                            &mut params.pigment_strength,
                            0.0..=2.0,
                        );
                        slider(ui, "Edge Strength", &mut params.edge_strength, 0.0..=1.0);
                        slider(ui, "Percentile Low", &mut params.percentile_low, 0.0..=49.0);
                        slider(
                            ui,
                            "Percentile High",
                            &mut params.percentile_high,
                            51.0..=100.0,
                        );
                    });
            },
        );
        self.depth_window_open = open;
        if changed {
            // Sliders, checkboxes and presets edit pending values
            // only. Nothing rerenders until Refresh is clicked.
            self.depth_pending = Some(params.sanitized());
        }
        if refresh {
            self.apply_depth_params(ctx, params);
        }
    }
    pub(crate) fn tabs(&mut self, ctx: &egui::Context, gl: Option<&eframe::glow::Context>) {
        // egui chooses directional focus before widgets are drawn. The planner
        // owns arrow keys, so cancel that navigation before even drawing tabs.
        if matches!(self.screen, AppScreen::BasePlanning)
            && ctx.input(|i| {
                [
                    egui::Key::ArrowUp,
                    egui::Key::ArrowDown,
                    egui::Key::ArrowLeft,
                    egui::Key::ArrowRight,
                ]
                .iter()
                .any(|key| i.key_pressed(*key))
            })
        {
            ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
        }
        let switching_busy = self.switching_busy();
        self.game_icons.poll(ctx);
        let (selected_game, _) = game_profile::switch_ui(
            ctx,
            game_profile::active(),
            switching_busy,
            &self.game_icons,
        );
        if selected_game != game_profile::active() {
            self.switch_game(ctx, selected_game, gl);
        }
        let previous = self.screen;
        if !self.show_setup_screen
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K))
        {
            self.global_search.toggle();
        }
        if !self.global_search.open {
            self.tab_keyboard(ctx);
        }
        egui::TopBottomPanel::top("application_tabs").show(ctx, |ui| {
            let primary: Vec<_> =
                primary_tabs(game_profile::active(), self.unfinished.map_3d).collect();
            let mut utility = vec![(AppScreen::ImportData, "Import Data")];
            if game_profile::capabilities().save_files {
                utility.push((AppScreen::Saves, "Saves"));
            }
            utility.push((AppScreen::Settings, "Settings"));
            let spacing = ui.spacing().item_spacing.x;
            let tabs_width = |tabs: &[(AppScreen, &'static str)]| {
                tabs.iter()
                    .map(|(_, name)| crate::ui_polish::button_width(ui, name))
                    .sum::<f32>()
                    + spacing * tabs.len().saturating_sub(1) as f32
            };
            // Keep the utility tabs right-aligned whenever both groups
            // fit with a clear gap. Only at narrow widths or large text
            // do all tabs wrap in reading order instead of clipping.
            if tabs_width(&primary)
                + tabs_width(&utility)
                + crate::ui_polish::button_width(ui, "Search")
                + spacing * 3.0
                <= ui.available_width()
            {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        for (screen, name) in utility.iter().rev() {
                            self.navigation_tab(ui, *screen, name);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            for (screen, name) in &primary {
                                self.navigation_tab(ui, *screen, name);
                            }
                            if ui.button("Search").clicked() {
                                self.global_search.toggle();
                            }
                        });
                    });
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    for (screen, name) in primary.iter().chain(&utility) {
                        self.navigation_tab(ui, *screen, name);
                    }
                    if ui.button("Search").clicked() {
                        self.global_search.toggle();
                    }
                });
            }
        });
        if previous == AppScreen::Encyclopedia && self.screen != previous {
            self.encyclopedia.stop_audio();
        }
        if previous == AppScreen::Events && self.screen != previous {
            self.events.stop_audio();
        }
    }
    /// Place any Add to Map snapshots queued by Base Planning
    /// at the map centre (selected and persisted by the map
    /// planner) and switch to the Map. While the map is still
    /// loading the snapshots stay queued and the Map screen
    /// shows its loading state; they place as soon as the map
    /// exists. Returns true when snapshots were queued.
    fn consume_pending_map_snapshots(&mut self) -> bool {
        if !self.base_planner.has_pending_map_snapshots() {
            return false;
        }
        if let Some(atlas) = self.atlas.as_mut() {
            let centre = atlas.center;
            let root = atlas.map_data_root.clone();
            for snapshot in self.base_planner.take_pending_map_snapshots() {
                atlas.map_planner.add_snapshot(snapshot, centre, &root);
            }
        }
        self.screen = AppScreen::Map;
        true
    }
}
impl eframe::App for DistributionApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // Global search is the topmost overlay on every tab, so
        // Escape closes it first, before any tab, dialog or
        // focused field below can consume the key.
        self.global_search.close_on_escape(ctx);
        // Never follow the OS light/dark setting: egui would otherwise
        // swap to its own style for the system appearance, mixing its
        // palette with the selected Atlas theme. Reapply only when the
        // context theme disagrees with the selected palette, so a
        // chosen Light theme is not reapplied on every frame.
        if theme_needs_reapply(ctx)
            || crate::ui_polish::current_theme() != (self.theme_name, self.theme_dark)
        {
            apply_theme(ctx, self.text_size, self.theme_name, self.theme_dark);
        }
        if let Some(message) = self.base_planner.poll_model_export(ctx) {
            self.companion.report(message);
        }
        // Imports landing invalidate the map and planner GPU state;
        // free it this frame instead of retaining it until those
        // screens next paint (unified-memory pressure during imports).
        if let Some(gl) = frame.gl() {
            self.map3d.destroy_invalidated(gl);
            self.base_planner.destroy_invalidated(gl);
        }
        #[cfg(all(debug_assertions, feature = "game-data-tests"))]
        if let Some(path) = std::env::var_os("ATLAS_REVIEW_STATE") {
            if let Ok(bytes) = std::fs::read(&path)
                && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
            {
                if let Some(game) = value
                    .get("game")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                {
                    self.switch_game(ctx, game, frame.gl().map(|gl| gl.as_ref()));
                }
                self.show_setup_screen = false;
                let id = value["entry"].as_str().unwrap_or("");
                match value["screen"].as_str().unwrap_or("tools") {
                    "encyclopedia" => {
                        self.screen = AppScreen::Encyclopedia;
                        self.encyclopedia.select_entry(id);
                    }
                    "events" => {
                        self.screen = AppScreen::Events;
                        self.events.select_entry(id);
                    }
                    "crafting" => {
                        self.screen = AppScreen::Crafting;
                        self.crafting.review_select(id);
                    }
                    "base" => {
                        self.screen = AppScreen::BasePlanning;
                    }
                    "map" => {
                        self.screen = AppScreen::Map;
                        if let Some(atlas) = &mut self.atlas
                            && atlas.pick.is_none()
                        {
                            let target = atlas
                                .objects
                                .iter()
                                .position(|o| atlas.meta.types[o.entity].tech == id)
                                .map(Pick::Object);
                            atlas.navigate_pick(target);
                        }
                    }
                    _ => {
                        self.screen = AppScreen::PlanningTools;
                        self.companion.review_state(
                            &value,
                            ctx,
                            self.atlas.as_ref(),
                            self.saves.snapshot_for_active().as_deref(),
                        );
                    }
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }

        if !self.map3d.background_export_ui(ctx)
            && let Some(atlas) = &mut self.atlas
            && self.map3d.export_ui(ctx, frame, atlas)
        {
            return;
        }
        self.resource_monitor
            .set_enabled(self.debug.resource_monitor, ctx);
        if self.debug.resource_monitor {
            let mut open = true;
            self.resource_monitor.ui(ctx, &mut open);
            if !open {
                self.debug.resource_monitor = false;
                self.debug.save(&setup::app_dir());
                self.resource_monitor.set_enabled(false, ctx);
            }
        }
        self.sync_depth_params(ctx);
        self.depth_debug_window(ctx);
        self.poll_imports(ctx);
        self.poll_map_choices();
        self.poll_map_load(ctx);
        self.import_queue_ui(ctx);
        self.setup_screen.mesh_depth_feature = self.unfinished.mesh_depth;
        for job in &mut self.background_imports {
            job.mesh_depth_feature = self.unfinished.mesh_depth;
        }
        self.data_manager.imports_busy = std::iter::once(&self.setup_screen)
            .chain(self.background_imports.iter())
            .any(|job| job.profile() == game_profile::active() && job.is_running())
            || self.map_load_job.is_some();
        if self.map_load_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        self.saves.poll();
        self.encyclopedia.save = self.saves.snapshot_for_active();
        if let Some(atlas) = &mut self.atlas {
            // Floor Plans and Show Interior turn on whenever a
            // save finishes loading, overriding a persisted off;
            // toggling them off afterwards lasts until the next load.
            if self.saves.take_load_finished() {
                atlas.save_floor_plans = true;
                atlas.save_show_interior = true;
                atlas.dirty = true;
            }
            atlas.set_save(self.saves.snapshot_for_active());
        }
        self.events.save = self.saves.snapshot_for_active();
        self.crafting.snapshot = self.saves.snapshot_for_active();
        if self.screen == AppScreen::Map3d && !self.unfinished.map_3d {
            self.screen = AppScreen::Map;
        }
        if let Some(game) = self.pending_game_switch.take() {
            self.switch_game(ctx, game, frame.gl().map(|gl| gl.as_ref()));
        }
        self.tabs(ctx, frame.gl().map(|gl| gl.as_ref()));
        if let Some((key, Ok(()))) = self.data_manager.poll() {
            self.changed_data(ctx, data_manager::affects_map(&key));
            if self.show_debug_import_menu {
                self.debug_import_menu.refresh();
            }
        }
        if self.show_setup_screen {
            self.setup_screen.ui(ctx);
            if self.setup_screen.restart_requested {
                self.setup_screen.restart_requested = false;
                self.restart(ctx);
                return;
            }
            if self.setup_screen.back_requested {
                self.setup_screen.back_requested = false;
                self.show_setup_screen = false;
                if self.show_debug_import_menu {
                    self.debug_import_menu.refresh();
                }
                ctx.request_repaint();
            }
            // A worker may finish between the update poll and drawing its setup page.
            if self.setup_screen.ready {
                ctx.request_repaint();
            }
            return;
        }
        if self.show_debug_import_menu {
            let game = game_profile::active();
            let busy = self.mutation_busy();
            match self.debug_import_menu.ui(ctx, game, busy) {
                Some(debug_import_menu::Action::Back) => {
                    self.show_debug_import_menu = false;
                    self.screen = AppScreen::Settings;
                }
                Some(debug_import_menu::Action::Import(script_id)) => {
                    self.open_setup_screen(setup::Setup::debug_script_import(script_id));
                }
                Some(debug_import_menu::Action::DeleteSection {
                    script_id,
                    section_key,
                }) => {
                    self.data_manager
                        .delete(game, storage::data_dir(), section_key);
                    self.debug_import_menu.note_deleted(game, &script_id);
                }
                Some(debug_import_menu::Action::DeleteArtifact {
                    script_id,
                    artifact,
                }) => {
                    let request = crate::map_imports::Request::new("delete", vec![artifact]);
                    self.debug_import_menu.note_deleted(game, &script_id);
                    self.open_setup_screen(setup::Setup::profile_delete_confirmed(request));
                }
                None => {}
            }
            return;
        }
        if matches!(self.screen, AppScreen::Map | AppScreen::Map3d) {
            self.map_toolbar(ctx);
        }
        self.map3d.map_render_debug = self.debug.map_render;
        self.map3d.export_view_debug = self.debug.export_view;
        self.map3d.small_export_sections = self.debug.small_export_sections;
        identifiers::set_prefer_ids(self.debug.prefer_ids);
        self.display.prefer_ids = self.debug.prefer_ids;
        if let Some(atlas) = &mut self.atlas {
            atlas.map_render_debug = self.debug.map_render;
            atlas.test_area = self.debug.test_area;
            atlas.show_counts = self.debug.show_counts;
            self.display.apply(&mut atlas.names);
            atlas.set_save(self.saves.snapshot_for_active());
            atlas.update_floating_island_bounds();
            atlas.update_floating_island_depth(ctx);
            atlas.object_renders_enabled =
                self.unfinished.object_renders && game_profile::capabilities().object_renders;
            // Failed model/texture imports must not present stale
            // overlays as available: force those layers off until a
            // later import succeeds (Data Manager shows Failed
            // Import with an Import button for each). Map-only
            // state, so only Map/3D Map frames pay for it; the
            // first map frame after switching applies it before
            // anything renders.
            if matches!(self.screen, AppScreen::Map | AppScreen::Map3d) {
                let data = storage::data_dir();
                // One failure-record read per frame, not one per
                // feature check.
                let failures = crate::import_failures::failures_for_data(&data);
                // Corrupt record fails closed for every map feature.
                let failed =
                    |feature: &str| crate::import_failures::feature_failed(&failures, feature);
                if failed("aurora-models") {
                    atlas.aurora_texture = false;
                }
                if failed("base-models") {
                    atlas.alien_bases = false;
                    atlas.degasi_bases = false;
                    atlas.alien_base_textures = false;
                }
                if failed("object-models") {
                    atlas.render_wrecks = false;
                    atlas.render_lifepods = false;
                    atlas.render_props = false;
                    atlas.object_textures = false;
                }
                if failed("alien-arch-links") {
                    atlas.overlays.disable_arches();
                }
                if failed("brine-pools") {
                    atlas.overlays.disable_brine();
                }
                if failed("aurora-hazards") {
                    atlas.overlays.disable_hazards();
                }
                if failed("sea-treader") {
                    atlas.overlays.disable_treaders();
                }
                if failed("vehicle-bay") {
                    atlas.overlays.disable_build_area();
                }
                if failed("lifepod") {
                    atlas.start_area = false;
                    atlas.start_area_available = false;
                }
                if failed("aurora-shape") {
                    // Shape fill only: textured Aurora models are a
                    // separate section and stay available.
                    atlas.aurora_shape_available = false;
                }
                if failed("scanner") {
                    atlas.planning.disable_scanner();
                }
                if failed("temperature") {
                    atlas.planning.disable_temperature();
                }
                if failed("map-textures")
                    || failures.contains_key(crate::import_failures::CORRUPT_KEY)
                    || failures
                        .contains_key(&crate::map_artifacts::ArtifactRef::palette().failure_key())
                    || self.selected_terrain_mesh.as_ref().is_some_and(|mesh| {
                        failures.contains_key(
                            &crate::map_artifacts::ArtifactRef::mapping(mesh).failure_key(),
                        )
                    })
                    || !atlas.terrain_textures_available
                {
                    atlas.terrain_colours = false;
                }
            }
            atlas.alien_arches_enabled = self.unfinished.alien_arches;
            atlas.brine_pools_enabled = self.unfinished.brine_pools
                && game_profile::active() == game_profile::Game::Subnautica;
            atlas.mesh_depth_enabled = self.unfinished.mesh_depth;
            atlas.mesh_depth_gpu_enabled = self.unfinished.mesh_depth_gpu;
            atlas.refresh_mesh_depth();
            atlas.show_object_filter_list = self.unfinished.show_object_filter_list;
            // Object-render toggles keep their values while the feature
            // is off; consumption sites gate on object_renders_enabled
            // instead of this frame loop clearing independent toggles.
            if !atlas.alien_arches_enabled {
                atlas.overlays.disable_arches();
            }
            if !atlas.brine_pools_enabled {
                atlas.overlays.disable_brine();
            }
            atlas.show_temperature = self.show_temperature;
            if !atlas.show_temperature {
                // Hidden section, hidden overlay: never render
                // temperature behind controls the user cannot see.
                atlas.planning.disable_temperature();
            }
        }
        self.encyclopedia.display = self.display;
        self.events.display = self.display;
        if let Some(position) = self.atlas.as_mut().and_then(|a| a.picked_site.take()) {
            self.companion.add_site(position);
            self.screen = AppScreen::PlanningTools;
        }
        // Snapshots queued while the map was loading place as
        // soon as it exists, even if the user has since moved
        // to another screen.
        if self.atlas.is_some() {
            self.consume_pending_map_snapshots();
        }
        match self.screen {
            AppScreen::BasePlanning => {
                if let Some(import) = failed_section_gate(ctx, "base-planning", "Base Planning") {
                    if import {
                        self.open_setup_screen(setup::Setup::section_import(
                            "base-planning".into(),
                        ));
                    }
                } else {
                    self.base_planner
                        .set_floorplan_debug_toggles(self.debug.floor_plan_debug_toggles);
                    let import = self.base_planner.ui(ctx, frame);
                    if !self.consume_pending_map_snapshots() && import {
                        self.open_setup_screen(setup::Setup::section_import(
                            "base-planning".into(),
                        ));
                    }
                }
            }
            AppScreen::Settings => self.settings(ctx),
            AppScreen::Map3d => {
                if let Some(import) = failed_section_gate(ctx, "map3d", "3D Map") {
                    if import {
                        self.open_setup_screen(setup::Setup::section_import("map".into()));
                    }
                } else {
                    let import = if self.map_load_job.is_some() {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            crate::ui_polish::loading_row(ui, "Loading map data…");
                        });
                        false
                    } else if let Some(atlas) = &mut self.atlas {
                        atlas.marker_scale = self.marker_scale;
                        atlas.interface_shared(ctx, Some((&mut self.map3d, frame)))
                    } else {
                        self.map3d.ui(ctx, frame, None)
                    };
                    if import {
                        self.open_setup_screen(setup::Setup::profile_import(
                            crate::map_imports::Request::new(
                                "import",
                                vec![crate::map_artifacts::ArtifactRef::mesh(
                                    crate::map_artifacts::DEFAULT_MESH_ID,
                                )],
                            ),
                        ));
                    }
                }
            }
            AppScreen::Saves => {
                self.saves.ui(ctx);
            }
            AppScreen::ImportData => {
                if let Some(action) = self.data_manager.ui(
                    ctx,
                    game_profile::active(),
                    &storage::data_dir(),
                    self.map_restart,
                    self.unfinished.mesh_depth,
                    &(
                        self.selected_terrain_grids.clone(),
                        self.selected_terrain_mesh.clone(),
                    ),
                ) {
                    match action {
                        data_manager::Action::Profile(request) => {
                            let background = request.background;
                            let mut setup = setup::Setup::profile_import(request);
                            setup.mesh_depth_feature = self.unfinished.mesh_depth;
                            if background && setup.start_saved(ctx) {
                                self.background_imports.push(setup);
                                ctx.request_repaint();
                            } else {
                                self.open_setup_screen(setup);
                            }
                        }
                        data_manager::Action::Restart => self.restart(ctx),
                        data_manager::Action::Import(key) => {
                            self.open_setup_screen(setup::Setup::section_import(key));
                        }
                        data_manager::Action::Delete(key) => {
                            self.events.stop_audio();
                            self.data_manager.delete(
                                game_profile::active(),
                                storage::data_dir(),
                                key,
                            );
                        }
                    }
                }
            }

            AppScreen::Map => {
                // A terrain selection does not make a failed map
                // section available: gate regardless of selection.
                if let Some(import) = failed_section_gate(ctx, "map", "Map") {
                    if import {
                        self.open_setup_screen(setup::Setup::section_import("map".into()));
                    }
                } else if let Some(atlas) = &mut self.atlas {
                    atlas.marker_scale = self.marker_scale;
                    atlas.interface_maps(ctx, None, Some((&mut self.map3d, frame)));
                } else {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if self.map_load_job.is_some() {
                            crate::ui_polish::loading_row(ui, "Loading map data…");
                        } else if self.map_restart && self.map_error.is_none() {
                            crate::ui_polish::heading(ui, "Map data imported");
                            ui.label("Restart Atlas to open the updated map.");
                            if ui.button("Restart Atlas").clicked() {
                                self.restart(ctx);
                            }
                        } else {
                            crate::ui_polish::heading(ui, "Map data is unavailable");
                            if let Some(error) = &self.map_error {
                                crate::ui_polish::error_label(ui, error);
                            }
                            if ui.button("Open Import Data").clicked() {
                                self.screen = AppScreen::ImportData;
                            }
                        }
                    });
                }
            }
            AppScreen::Encyclopedia => {
                if let Some(import) = failed_section_gate(ctx, "encyclopedia", "Encyclopedia") {
                    if import {
                        self.open_setup_screen(setup::Setup::encyclopedia_import());
                    }
                } else if self.encyclopedia.ui_with_frame(
                    ctx,
                    frame,
                    self.debug.encyclopedia_curve_previews,
                    self.debug.show_only_unused_enabled,
                ) {
                    self.open_setup_screen(setup::Setup::encyclopedia_import());
                }
            }
            AppScreen::PlanningTools => {
                self.companion.progression_enabled = self.unfinished.progression;
                self.companion.sidebar(ctx);
                // Each tool gates on its own split section only:
                // a failed part never closes a sibling tool.
                let gate = match self.companion.view {
                    companion::View::Food => failed_section_gate(ctx, "food", "Food")
                        .map(|import| (import, "food-rules")),
                    companion::View::Garden => failed_section_gate(ctx, "garden", "Garden")
                        .map(|import| (import, "garden-rules")),
                    companion::View::Resources => {
                        failed_section_gate(ctx, "renewables", "Renewables")
                            .map(|import| (import, "renewable-rules"))
                    }
                    companion::View::Blueprints => {
                        failed_section_gate(ctx, "blueprints", "Blueprints")
                            .map(|import| (import, "blueprint-rules"))
                    }
                    companion::View::Fuel => failed_section_gate(ctx, "fuel", "Power Generation")
                        .map(|import| (import, "fuel-power-rules")),
                    companion::View::Commands => failed_section_gate(ctx, "commands", "Commands")
                        .map(|import| (import, "command-rules")),
                    companion::View::Sites => failed_section_gate(ctx, "sites", "Base Locations")
                        .map(|import| (import, "map-objects")),
                    companion::View::Timeline => {
                        failed_section_gate(ctx, "progression", "Progression")
                            .map(|import| (import, "event-entries"))
                    }
                    // Completion gates per group inside its screen
                    // (split sources); Saved Bases and Base Sharing
                    // are save-derived, with no import section of
                    // their own to fail.
                    _ => None,
                };
                if let Some((import, key)) = gate {
                    if import {
                        self.open_setup_screen(setup::Setup::section_import(key.into()));
                    }
                } else if !matches!(
                    self.companion.view,
                    companion::View::Blueprints | companion::View::Fuel
                ) {
                    if self.companion.view == companion::View::Sharing {
                        self.base_planner.ensure_loaded();
                    }
                    let share = (self.companion.view == companion::View::Sharing).then(|| {
                        companion::ShareInput {
                            base: self.base_planner.share_plan(),
                        }
                    });
                    if let Some(action) = self.companion.ui(
                        ctx,
                        &storage::data_dir(),
                        self.saves.snapshot_for_active().as_deref(),
                        self.atlas.as_mut(),
                        share,
                        self.debug.show_only_unused_enabled,
                    ) {
                        self.companion_action(ctx, action);
                    }
                } else {
                    self.base_planner.ensure_loaded();
                    let base_load = self.base_planner.summary().consumption;
                    if let Some(action) = self.planning_tools.ui(
                        ctx,
                        &storage::data_dir(),
                        self.saves.snapshot_for_active().as_deref(),
                        base_load,
                        if self.companion.view == companion::View::Fuel {
                            planning::ToolPage::Fuel
                        } else {
                            planning::ToolPage::Blueprints
                        },
                        planning::ToolOptions {
                            blueprint_fragments: self.unfinished.blueprint_fragments,
                            show_only_unused_enabled: self.debug.show_only_unused_enabled,
                            progression_enabled: self.unfinished.progression,
                        },
                    ) {
                        match action {
                            planning::Action::Import(section) => {
                                self.open_setup_screen(setup::Setup::section_import(section.into()))
                            }
                            planning::Action::Event(id) => {
                                if self.unfinished.progression {
                                    self.companion.select_event(id);
                                } else {
                                    self.events.select_entry(&id);
                                    self.screen = AppScreen::Events;
                                }
                            }
                            planning::Action::Crafting(tech) => {
                                if self.crafting.focus_tech(&tech) {
                                    self.screen = AppScreen::Crafting;
                                } else {
                                    self.companion.report(
                                        "No crafting recipe for this blueprint is imported.".into(),
                                    );
                                }
                            }
                            planning::Action::Map(tech) => {
                                if let Some(atlas) = &mut self.atlas {
                                    let site = tech.strip_prefix("site:").and_then(|id| {
                                        atlas
                                            .overlays
                                            .sites
                                            .iter()
                                            .enumerate()
                                            .find(|(_, site)| site.id == id)
                                            .map(|(index, site)| {
                                                (index, site.position_xyz, site.prefab.clone())
                                            })
                                    });
                                    let prefab = site.map(|(index, position, prefab)| {
                                        atlas.center = [position[0], position[2]];
                                        atlas.navigate_pick(Some(Pick::Site(index)));
                                        prefab
                                    });
                                    atlas.selected = atlas
                                        .meta
                                        .types
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, e)| {
                                            prefab
                                                .as_ref()
                                                .map(|p| e.prefab == *p)
                                                .unwrap_or(e.tech == tech)
                                        })
                                        .map(|(i, _)| i)
                                        .collect();
                                    atlas.placed = true;
                                    atlas.spawn = true;
                                    atlas.only_current_layer = false;
                                    atlas.dirty = true;
                                    self.screen = AppScreen::Map;
                                } else {
                                    self.open_setup_screen(setup::Setup::section_import(
                                        "map".into(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            AppScreen::Crafting => {
                if let Some(import) = failed_section_gate(ctx, "crafting", "Crafting") {
                    if import {
                        self.open_setup_screen(setup::Setup::crafting_import());
                    }
                } else if self.crafting.ui(ctx, self.debug.show_only_unused_enabled) {
                    self.open_setup_screen(setup::Setup::crafting_import());
                }
            }
            AppScreen::Events => {
                if let Some(import) = failed_section_gate(ctx, "events", "Events")
                    .or_else(|| failed_section_gate(ctx, "audio", "Event Audio"))
                {
                    if import {
                        self.open_setup_screen(setup::Setup::events_import());
                    }
                } else if self.events.ui(ctx) {
                    self.open_setup_screen(setup::Setup::events_import());
                }
            }
        }
        // Global search overlay, above every tab. Taken out so
        // activation can mutate the whole app.
        let mut search = std::mem::take(&mut self.global_search);
        search.ui(self, ctx);
        self.global_search = search;
    }
    fn on_exit(&mut self, context: Option<&eframe::glow::Context>) {
        if let Some(atlas) = &mut self.atlas {
            atlas.on_exit(context);
        }
        if let Some(gl) = context {
            self.map3d.destroy(gl);
            self.base_planner.destroy(gl);
        }
        self.setup_screen.cancel();
        for setup in &self.background_imports {
            setup.cancel();
        }
        self.crafting.save();
        self.base_planner.checkpoint_if_resumed();
        // A Colour Depth or Biome Map toggle in the final frame
        // writes shared state before the next sync; persist it so
        // quit and restart keep the applied and previous depth
        // parameters.
        let shared = maps::depth_params();
        let shared_previous = maps::previous_depth_params();
        if shared != self.debug.depth || shared_previous != self.debug.depth_previous {
            self.debug.depth = shared;
            self.debug.depth_previous = shared_previous;
            self.debug.save(&setup::app_dir());
        }
        self.save_preferences();
        persistence::report_errors();
    }
}
/// The one Atlas colour scheme, built entirely from `ui_polish`
/// tokens: deep-blue panels, pale text, and every surface egui would
/// otherwise leave at its grey dark defaults (windows, popups, text
/// edits, selection, widget states, hyperlinks, striped rows) in the
/// same palette, so dialogs and menus match the panels behind them.
pub(crate) fn atlas_visuals() -> egui::Visuals {
    use crate::ui_polish as ui;
    let widget =
        |fill: Color32, stroke: Color32, fg: Color32, expansion: f32| egui::style::WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: fill,
            bg_stroke: egui::Stroke::new(1_f32, stroke),
            corner_radius: egui::CornerRadius::same(ui::CONTROL_RADIUS),
            fg_stroke: egui::Stroke::new(1_f32, fg),
            expansion,
        };
    let dark = crate::ui_polish::current_palette().dark;
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.dark_mode = dark;
    visuals.override_text_color = None;
    visuals.weak_text_color = Some(ui::MUTED());
    // Ignored while weak_text_color is set; kept explicit so removing
    // the colour could not silently change weak-text contrast.
    visuals.weak_text_alpha = 1.0;
    visuals.widgets.noninteractive = widget(ui::PANEL_FILL(), ui::SEPARATOR(), ui::TEXT(), 0.);
    visuals.widgets.inactive = widget(ui::WIDGET_FILL(), ui::WIDGET_STROKE(), ui::TEXT(), 0.);
    visuals.widgets.hovered = widget(
        ui::WIDGET_HOVER_FILL(),
        ui::WIDGET_HOVER_STROKE(),
        ui::TEXT(),
        0.,
    );
    visuals.widgets.active = widget(ui::WIDGET_ACTIVE_FILL(), ui::ACCENT(), ui::TEXT(), 0.);
    visuals.widgets.open = widget(ui::WIDGET_HOVER_FILL(), ui::WIDGET_STROKE(), ui::TEXT(), 0.);
    // Selection matches the framed selectable rows (SELECTED_FILL()).
    visuals.selection.bg_fill = ui::SELECTED_FILL();
    visuals.selection.stroke = egui::Stroke::new(1_f32, ui::TEXT());
    visuals.hyperlink_color = ui::ACCENT_TEXT();
    visuals.faint_bg_color = ui::FAINT_FILL();
    // Scrollbar tracks use extreme_bg_color; panel fill keeps them
    // from reading as a black bar on the panel edge.
    visuals.extreme_bg_color = ui::PANEL_FILL();
    visuals.text_edit_bg_color = Some(ui::TEXT_EDIT_FILL());
    visuals.code_bg_color = ui::TEXT_EDIT_FILL();
    visuals.warn_fg_color = ui::GOLD();
    visuals.error_fg_color = ui::RED();
    visuals.window_fill = ui::WINDOW_FILL();
    visuals.window_stroke = egui::Stroke::new(1_f32, ui::CARD_STROKE());
    visuals.window_corner_radius = egui::CornerRadius::same(ui::WINDOW_RADIUS);
    visuals.menu_corner_radius = egui::CornerRadius::same(ui::MENU_RADIUS);
    visuals.panel_fill = ui::PANEL_FILL();
    visuals.text_cursor.stroke = egui::Stroke::new(2_f32, ui::ACCENT());
    visuals.slider_trailing_fill = true;
    // No indent guide lines under collapsing headers, anywhere.
    visuals.indent_has_left_vline = false;
    visuals
}
/// Pin the selected Atlas scheme regardless of the OS appearance,
/// and set the shared text scale and base spacing. The theme
/// preference is forced to the palette's dark/light variant (not
/// `System`), and both style slots get the full Atlas theme so no
/// path can surface egui's own palette or grey defaults. Base item
/// spacing lives here, so the whole app has one density from
/// startup instead of changing when map data loads.
pub(crate) fn apply_theme(
    ctx: &egui::Context,
    text_size: f32,
    theme: crate::ui_polish::ThemeName,
    dark: bool,
) {
    crate::ui_polish::set_palette(theme, dark);
    apply_atlas_theme(ctx, text_size);
}
/// The egui theme matching the selected palette variant.
fn palette_theme() -> egui::Theme {
    if crate::ui_polish::current_palette().dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    }
}
/// True when something (the OS appearance, a `System` preference)
/// moved the context away from the selected palette variant.
fn theme_needs_reapply(ctx: &egui::Context) -> bool {
    ctx.theme() != palette_theme()
}
pub(crate) fn apply_atlas_theme(ctx: &egui::Context, text_size: f32) {
    ctx.set_theme(palette_theme());
    ctx.all_styles_mut(|style| {
        style.visuals = atlas_visuals();
        style.spacing.item_spacing = crate::ui_polish::ITEM_SPACING;
        style.spacing.slider_width = crate::ui_polish::SLIDER_WIDTH;
        style.spacing.combo_width = crate::ui_polish::COMBO_WIDTH;
        // Collapsing triangles paint their own fixed slot and do
        // not read icon_width; indent matches that slot so native
        // indented bodies line up. icon_width sizes checkboxes
        // only: box max(18, text), tick 57% of the box, 6pt gap.
        style.spacing.indent = crate::ui_polish::COLLAPSING_INDENT;
        style.spacing.icon_width = crate::ui_polish::checkbox_box_size(text_size);
        style.spacing.icon_width_inner =
            style.spacing.icon_width * crate::ui_polish::CHECKBOX_TICK_FRACTION;
        style.spacing.icon_spacing = crate::ui_polish::CHECKBOX_SPACING;
        for (kind, points) in [
            (egui::TextStyle::Body, text_size),
            (egui::TextStyle::Button, text_size),
            (egui::TextStyle::Small, text_size - 2.0),
            (egui::TextStyle::Heading, text_size + 8.0),
            (egui::TextStyle::Monospace, text_size - 1.0),
        ] {
            if let Some(font) = style.text_styles.get_mut(&kind) {
                font.size = points;
            }
        }
    });
}

#[cfg(test)]
mod game_parity_tests {
    use super::*;
    #[test]
    fn light_theme_is_not_reapplied_every_frame() {
        let ctx = egui::Context::default();
        apply_theme(&ctx, 18.0, crate::ui_polish::ThemeName::Atlas, false);
        assert_eq!(ctx.theme(), egui::Theme::Light);
        // The per-frame guard must accept the chosen Light variant,
        // and still catch a context moved to the other variant.
        assert!(!theme_needs_reapply(&ctx));
        ctx.set_theme(egui::Theme::Dark);
        assert!(theme_needs_reapply(&ctx));
        apply_theme(&ctx, 18.0, crate::ui_polish::ThemeName::Atlas, true);
        assert!(!theme_needs_reapply(&ctx));
    }
    #[test]
    fn atlas_theme_stays_dark_when_the_system_prefers_light() {
        crate::ui_polish::set_palette(crate::ui_polish::ThemeName::Atlas, true);
        let ctx = egui::Context::default();
        // Simulate macOS Light mode: system theme light, preference System.
        let light_input = || egui::RawInput {
            system_theme: Some(egui::Theme::Light),
            ..Default::default()
        };
        ctx.set_theme(egui::ThemePreference::System);
        let _ = ctx.run(light_input(), |_| {});
        assert_eq!(ctx.theme(), egui::Theme::Light);
        apply_atlas_theme(&ctx, 18.0);
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        // Even if something flips the preference back, both style slots
        // carry the Atlas palette, never egui's light one.
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let visuals = &ctx.style_of(theme).visuals;
            assert!(visuals.dark_mode);
            // Full theme from tokens, not egui's grey defaults:
            // windows/popups, text edits, selection, widgets, links.
            assert_eq!(visuals.panel_fill, crate::ui_polish::PANEL_FILL());
            assert_eq!(visuals.window_fill, crate::ui_polish::WINDOW_FILL());
            assert_eq!(
                visuals.text_edit_bg_color,
                Some(crate::ui_polish::TEXT_EDIT_FILL())
            );
            assert_eq!(visuals.extreme_bg_color, crate::ui_polish::PANEL_FILL());
            assert_eq!(visuals.selection.bg_fill, crate::ui_polish::SELECTED_FILL());
            assert_eq!(visuals.hyperlink_color, crate::ui_polish::ACCENT_TEXT());
            assert_eq!(visuals.faint_bg_color, crate::ui_polish::FAINT_FILL());
            assert_eq!(visuals.weak_text_color, Some(crate::ui_polish::MUTED()));
            assert_eq!(visuals.error_fg_color, crate::ui_polish::RED());
            assert_eq!(visuals.warn_fg_color, crate::ui_polish::GOLD());
            assert_eq!(
                visuals.widgets.noninteractive.fg_stroke.color,
                crate::ui_polish::TEXT()
            );
            assert_eq!(
                visuals.widgets.inactive.bg_fill,
                crate::ui_polish::WIDGET_FILL()
            );
            assert_eq!(
                visuals.widgets.hovered.bg_fill,
                crate::ui_polish::WIDGET_HOVER_FILL()
            );
            assert_eq!(
                visuals.widgets.active.bg_fill,
                crate::ui_polish::WIDGET_ACTIVE_FILL()
            );
            // Base spacing comes from the theme in both style slots,
            // so density cannot depend on map data loading.
            assert_eq!(
                ctx.style_of(theme).spacing.item_spacing,
                crate::ui_polish::ITEM_SPACING
            );
        }
        // A later system appearance change cannot resurface light mode.
        let _ = ctx.run(light_input(), |_| {});
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert_eq!(
            ctx.style().visuals.panel_fill,
            crate::ui_polish::PANEL_FILL()
        );
    }
    #[test]
    fn saving_preferences_preserves_unknown_keys_and_unloaded_toggles() {
        let stored = serde_json::json!({
            "text_size": 18.0,
            "render_floating_island": false,
            "terrain_lod": false,
            "smooth_edges": true,
            "from_a_newer_build": {"nested": [1, 2]}
        });
        // Atlas failed to load, so save_preferences omits the atlas-owned
        // toggles from `known`; they must survive, along with unknown keys.
        let merged = merged_preferences(
            &stored,
            serde_json::json!({"text_size": 20.0, "marker_scale": 1.5}),
        )
        .expect("legacy unversioned preferences migrate");
        assert_eq!(merged["text_size"], 20.0);
        assert_eq!(merged["marker_scale"], 1.5);
        assert_eq!(merged["render_floating_island"], false);
        assert_eq!(merged["terrain_lod"], false);
        // The retired Smooth Edges key is removed, not preserved as
        // an unknown key.
        assert!(merged.get("smooth_edges").is_none());
        assert_eq!(
            merged["from_a_newer_build"]["nested"],
            serde_json::json!([1, 2])
        );
        // The legacy flat layout migrates by stamping the version; all
        // existing keys above kept their values.
        assert_eq!(merged["schema_version"], PREFERENCES_SCHEMA_VERSION);
    }
    #[test]
    fn preserved_imports_move_without_duplicating_or_keeping_idle_setup() {
        let running = setup::Setup::test_activity(game_profile::Game::BelowZero, true, None);
        let idle = setup::Setup::first_import_for(game_profile::Game::Subnautica, None);
        let preserved = take_preserved_imports(idle, vec![running]);
        assert_eq!(preserved.len(), 1);
        assert_eq!(preserved[0].profile(), game_profile::Game::BelowZero);

        let current = setup::Setup::test_activity(game_profile::Game::Subnautica, true, None);
        let preserved = take_preserved_imports(current, preserved);
        assert_eq!(preserved.len(), 2);
    }
    #[test]
    fn switching_to_a_game_without_data_promotes_its_running_import() {
        // Queued behind the running job, plus the other game's job:
        // only the running job for the target game moves to the
        // setup screen, and nothing is duplicated or dropped.
        let mut jobs = vec![
            setup::Setup::test_queued_activity(game_profile::Game::BelowZero),
            setup::Setup::test_activity(game_profile::Game::Subnautica, true, None),
            setup::Setup::test_activity(game_profile::Game::BelowZero, true, None),
        ];
        let promoted = take_running_import_for(game_profile::Game::BelowZero, &mut jobs)
            .expect("running Below Zero import");
        assert_eq!(promoted.profile(), game_profile::Game::BelowZero);
        assert!(promoted.is_running() && !promoted.is_queued());
        assert_eq!(jobs.len(), 2);
        assert!(jobs.iter().any(|job| job.is_queued()));
        assert!(
            jobs.iter()
                .any(|job| job.profile() == game_profile::Game::Subnautica)
        );

        // With only a queued job for the target game, that job is
        // the one shown, so no duplicate first-import form appears.
        let promoted = take_running_import_for(game_profile::Game::BelowZero, &mut jobs)
            .expect("queued Below Zero import");
        assert!(promoted.is_queued());
        assert_eq!(jobs.len(), 1);

        // No running job for the target game leaves the fresh
        // first-import form in place and every job untouched.
        assert!(take_running_import_for(game_profile::Game::BelowZero, &mut jobs).is_none());
        assert_eq!(jobs.len(), 1);
    }
    #[test]
    fn finished_import_retention_is_bounded_per_game() {
        let jobs = vec![
            setup::Setup::test_activity(game_profile::Game::Subnautica, false, Some("old".into())),
            setup::Setup::test_activity(game_profile::Game::BelowZero, true, None),
            setup::Setup::test_activity(game_profile::Game::Subnautica, false, Some("new".into())),
            setup::Setup::test_activity(game_profile::Game::BelowZero, false, None),
        ];
        let retained = prune_finished_imports(jobs);
        assert_eq!(retained.len(), 2);
        assert!(retained.iter().any(|job| job.is_running()));
        assert!(
            retained
                .iter()
                .any(|job| job.label().contains("Subnautica"))
        );
    }
    #[test]
    fn terrain_pair_migration_and_same_source_pairing() {
        let grids = vec!["full-1m".to_owned(), "mini2-1m".to_owned()];
        let meshes = vec![
            "full-1m".to_owned(),
            "full-half".to_owned(),
            "mini2-1m".to_owned(),
        ];
        // Legacy profile migrates to both sides; sub-metre mesh
        // pairs with the 1 m grid.
        assert_eq!(
            preference_terrain_pair(
                &serde_json::json!({"selected_map_profile": "full-half"}),
                &grids,
                &meshes,
                true,
            ),
            (Some("full-1m".into()), Some("full-half".into()))
        );
        // Grids-only and mesh-only are valid.
        assert_eq!(
            preference_terrain_pair(
                &serde_json::json!({
                    "selected_terrain_grids": "mini2-1m",
                    "selected_terrain_mesh": null
                }),
                &grids,
                &meshes,
                true,
            ),
            (Some("mini2-1m".into()), None)
        );
        assert_eq!(
            preference_terrain_pair(
                &serde_json::json!({
                    "selected_terrain_grids": null,
                    "selected_terrain_mesh": "full-half"
                }),
                &grids,
                &meshes,
                true,
            ),
            (None, Some("full-half".into()))
        );
        // Deliberate neither stays neither.
        assert_eq!(
            preference_terrain_pair(
                &serde_json::json!({
                    "selected_terrain_grids": null,
                    "selected_terrain_mesh": null,
                    "terrain_selection_explicit": true
                }),
                &grids,
                &meshes,
                true,
            ),
            (None, None)
        );
        // Deliberate neither with only the sole ready pair
        // auto-repairs to that pair: the toolbar would otherwise
        // hide with no terrain selected and no way to pick it.
        assert_eq!(
            preference_terrain_pair(
                &serde_json::json!({
                    "selected_terrain_grids": null,
                    "selected_terrain_mesh": null,
                    "terrain_selection_explicit": true
                }),
                &["full-1m".to_owned()],
                &["full-1m".to_owned()],
                true,
            ),
            (Some("full-1m".into()), Some("full-1m".into()))
        );
        // Unmarked neither is the older load-failure fallback and
        // recovers the default pair when artifacts are ready.
        assert_eq!(
            preference_terrain_pair(
                &serde_json::json!({
                    "selected_terrain_grids": null,
                    "selected_terrain_mesh": null
                }),
                &grids,
                &meshes,
                true,
            ),
            (Some("full-1m".into()), Some("full-1m".into()))
        );
        // Saving a failure fallback preserves the attempted pair,
        // never explicit nulls.
        assert_eq!(
            terrain_selection_preferences(
                &(None, None),
                &(Some("full-1m".into()), Some("full-1m".into())),
                true,
                false,
            ),
            serde_json::json!({
                "selected_terrain_grids": "full-1m",
                "selected_terrain_mesh": "full-1m",
                "terrain_selection_explicit": false
            })
        );
        // Same-source pairing: mismatched mesh drops, grids stay.
        assert_eq!(
            validate_terrain_pair(
                (Some("full-1m".into()), Some("mini2-1m".into())),
                &grids,
                &meshes,
                true,
            ),
            (Some("full-1m".into()), None)
        );
        // Below Zero never selects Mini2 Scanner artifacts.
        assert_eq!(
            validate_terrain_pair(
                (Some("mini2-1m".into()), Some("mini2-1m".into())),
                &grids,
                &meshes,
                false,
            ),
            (None, None)
        );
        // Deleted stored artifacts fall back to the default pair.
        assert_eq!(
            preference_terrain_pair(
                &serde_json::json!({
                    "selected_terrain_grids": "full-4m",
                    "selected_terrain_mesh": "full-4m"
                }),
                &grids,
                &meshes,
                true,
            ),
            (Some("full-1m".into()), Some("full-1m".into()))
        );
        assert_eq!(terrain_grids_label("custom-grid"), "custom-grid");
        assert_eq!(terrain_mesh_label("custom-mesh"), "custom-mesh");
        // Saving drops the legacy key.
        let merged = merged_preferences(
            &serde_json::json!({"selected_map_profile": "full-1m"}),
            serde_json::json!({
                "selected_terrain_grids": "full-1m",
                "selected_terrain_mesh": null
            }),
        )
        .unwrap();
        assert!(merged.get("selected_map_profile").is_none());
        assert_eq!(merged["selected_terrain_grids"], "full-1m");
        assert!(merged["selected_terrain_mesh"].is_null());
    }
    #[test]
    fn terrain_selector_source_switch_moves_companion_to_closest_detail() {
        let grids = vec![
            "mini2-4m".to_owned(),
            "mini2-1m".to_owned(),
            "full-4m".to_owned(),
            "full-2m".to_owned(),
            "full-1m".to_owned(),
        ];
        let meshes = vec![
            "mini2-4m".to_owned(),
            "mini2-2m".to_owned(),
            "full-4m".to_owned(),
            "full-1m".to_owned(),
            "full-half".to_owned(),
            "full-quarter".to_owned(),
        ];

        // Exact detail wins in both directions.
        assert_eq!(
            terrain_pair_after_grid_selection(
                &(Some("full-4m".into()), Some("full-4m".into())),
                Some("mini2-4m".into()),
                &meshes,
            ),
            (Some("mini2-4m".into()), Some("mini2-4m".into()))
        );
        assert_eq!(
            terrain_pair_after_mesh_selection(
                &(Some("mini2-4m".into()), Some("mini2-4m".into())),
                Some("full-4m".into()),
                &grids,
            ),
            (Some("full-4m".into()), Some("full-4m".into()))
        );

        // Closest detail is used when the exact companion was not
        // imported, including a sub-metre mesh moving to a 1 m grid.
        assert_eq!(
            terrain_pair_after_grid_selection(
                &(Some("full-1m".into()), Some("full-1m".into())),
                Some("mini2-1m".into()),
                &meshes,
            ),
            (Some("mini2-1m".into()), Some("mini2-2m".into()))
        );
        assert_eq!(
            terrain_pair_after_mesh_selection(
                &(Some("mini2-4m".into()), Some("mini2-4m".into())),
                Some("full-quarter".into()),
                &grids,
            ),
            (Some("full-1m".into()), Some("full-quarter".into()))
        );

        // No imported companion from the new source means None,
        // rather than retaining a mismatched pair.
        assert_eq!(
            terrain_pair_after_grid_selection(
                &(Some("full-1m".into()), Some("full-1m".into())),
                Some("mini2-1m".into()),
                &["full-1m".to_owned()],
            ),
            (Some("mini2-1m".into()), None)
        );
        assert_eq!(
            terrain_pair_after_mesh_selection(
                &(Some("full-1m".into()), Some("full-1m".into())),
                Some("mini2-2m".into()),
                &["full-1m".to_owned()],
            ),
            (None, Some("mini2-2m".into()))
        );

        // Same-source resolution remains independent, and None or
        // an already-absent companion leaves the other side alone.
        assert_eq!(
            terrain_pair_after_grid_selection(
                &(Some("full-1m".into()), Some("full-quarter".into())),
                Some("full-4m".into()),
                &meshes,
            ),
            (Some("full-4m".into()), Some("full-quarter".into()))
        );
        assert_eq!(
            terrain_pair_after_mesh_selection(
                &(Some("full-4m".into()), Some("full-1m".into())),
                Some("full-half".into()),
                &grids,
            ),
            (Some("full-4m".into()), Some("full-half".into()))
        );
        assert_eq!(
            terrain_pair_after_grid_selection(
                &(Some("full-1m".into()), Some("full-1m".into())),
                None,
                &meshes,
            ),
            (None, Some("full-1m".into()))
        );
        assert_eq!(
            terrain_pair_after_mesh_selection(
                &(Some("full-1m".into()), Some("full-1m".into())),
                None,
                &grids,
            ),
            (Some("full-1m".into()), None)
        );
        assert_eq!(
            terrain_pair_after_grid_selection(
                &(Some("full-1m".into()), None),
                Some("mini2-4m".into()),
                &meshes,
            ),
            (Some("mini2-4m".into()), None)
        );
        assert_eq!(
            terrain_pair_after_mesh_selection(
                &(None, Some("full-1m".into())),
                Some("mini2-4m".into()),
                &grids,
            ),
            (None, Some("mini2-4m".into()))
        );
    }
    #[test]
    fn terrain_toolbar_hides_only_for_sole_selected_pair() {
        let sole_grids = vec!["full-1m".to_owned()];
        let sole_meshes = vec!["full-1m".to_owned()];
        let selected = (Some("full-1m".into()), Some("full-1m".into()));
        assert!(!terrain_toolbar_needed(
            &sole_grids,
            &sole_meshes,
            &selected
        ));
        // Sole ready but unselected, or only one side selected:
        // selectors stay reachable.
        assert!(terrain_toolbar_needed(
            &sole_grids,
            &sole_meshes,
            &(None, None)
        ));
        assert!(terrain_toolbar_needed(
            &sole_grids,
            &sole_meshes,
            &(Some("full-1m".into()), None)
        ));
        assert!(terrain_toolbar_needed(
            &sole_grids,
            &sole_meshes,
            &(None, Some("full-1m".into()))
        ));
        // One-sided sole terrain, selected: hidden.
        assert!(!terrain_toolbar_needed(
            &sole_grids,
            &[],
            &(Some("full-1m".into()), None)
        ));
        // No terrain: Manage Map Imports recovery shows.
        assert!(terrain_toolbar_needed(&[], &[], &(None, None)));
        // Multiple choices always show, deliberate None included.
        let grids = vec!["full-1m".to_owned(), "mini2-1m".to_owned()];
        assert!(terrain_toolbar_needed(&grids, &sole_meshes, &(None, None)));
        assert!(sole_terrain_ready(&sole_grids, &sole_meshes));
        assert!(!sole_terrain_ready(&grids, &sole_meshes));
        assert!(!sole_terrain_ready(&[], &[]));
    }
    #[test]
    fn trim_map_edge_preference_defaults_and_preserves_explicit_choices() {
        // Older preferences without the key, and malformed hand
        // edits, use Trim off. A retired smooth_edges key is ignored.
        assert!(!trim_map_edge_preference(&serde_json::json!({})));
        assert!(!trim_map_edge_preference(&serde_json::json!({
            "trim_map_edge": "yes",
            "smooth_edges": true
        })));
        // Explicit choices survive migration in either direction.
        assert!(trim_map_edge_preference(&serde_json::json!({
            "trim_map_edge": true,
            "smooth_edges": false
        })));
        assert!(!trim_map_edge_preference(&serde_json::json!({
            "trim_map_edge": false
        })));
    }
    #[test]
    fn future_or_invalid_preferences_are_never_rewritten() {
        for stored in [
            serde_json::json!({"schema_version": PREFERENCES_SCHEMA_VERSION + 1, "text_size": 20.0}),
            serde_json::json!({"schema_version": "one", "text_size": 20.0}),
            serde_json::json!({"schema_version": -1}),
        ] {
            assert_eq!(preferences_version(&stored), None, "{stored}");
            assert!(
                merged_preferences(&stored, serde_json::json!({"text_size": 18.0})).is_none(),
                "future preferences must be left untouched: {stored}"
            );
        }
        assert_eq!(preferences_version(&serde_json::json!({})), Some(0));
        assert_eq!(
            preferences_version(&serde_json::json!({"schema_version": 1})),
            Some(1)
        );
    }
    #[test]
    fn restored_map_view_is_clamped_to_reachable_ranges() {
        let view: MapViewState = serde_json::from_value(serde_json::json!({
            "biome_step": 99, "small_caves": true, "cave_step": 9999,
            "cave_height": -99999.0, "center": [1e9, -1e9], "zoom": 1e9
        }))
        .unwrap();
        let view = view.sanitized();
        assert_eq!(view.biome_step, 5);
        assert_eq!(view.cave_step, 64);
        assert_eq!(view.cave_height, -2200.0);
        assert_eq!(view.center, [10000.0, -10000.0]);
        assert_eq!(view.zoom, 150.0);
        // Missing/garbage fields fall back instead of failing the load.
        let view: MapViewState = serde_json::from_value(serde_json::json!({"zoom": -3.0})).unwrap();
        let view = view.sanitized();
        assert_eq!(view.biome_step, 1);
        assert_eq!(view.zoom, 1.0);
        assert_eq!(view.center, [0.0, 0.0]);
        // Object Icons defaults on with the other save overlays
        // when the field is absent; an explicitly saved off
        // below still wins.
        assert!(view.save_object_icons);
        assert!(view.save_floor_plans);
        assert!(view.save_show_interior);
        assert!(view.save_pda_signals);
        let view: MapViewState = serde_json::from_value(serde_json::json!({
            "save_object_icons": false,
            "save_floor_plans": false,
            "save_show_interior": true,
            "save_pda_signals": false
        }))
        .unwrap();
        assert!(!view.save_object_icons);
        assert!(!view.save_floor_plans);
        assert!(view.save_show_interior);
        assert!(!view.save_pda_signals);
    }
    #[test]
    fn depth_edits_stay_pending_until_refresh() {
        let applied = maps::DepthParams::default();
        assert!(!depth_unapplied(applied, None));
        assert!(!depth_unapplied(applied, Some(applied)));
        let mut pending = applied;
        pending.ambient_fill += 0.01;
        assert!(depth_unapplied(applied, Some(pending)));
    }
    #[test]
    fn collapsing_headers_have_no_indent_guide_line() {
        let ctx = egui::Context::default();
        apply_atlas_theme(&ctx, 18.0);
        assert!(!ctx.style().visuals.indent_has_left_vline);
    }
    #[test]
    fn below_zero_exposes_all_shared_screens_except_deferred_world_3d() {
        let original: Vec<_> = primary_tabs(game_profile::Game::Subnautica, false)
            .map(|(_, name)| name)
            .collect();
        let below_zero: Vec<_> = primary_tabs(game_profile::Game::BelowZero, true)
            .map(|(_, name)| name)
            .collect();
        assert_eq!(original, below_zero);
        assert_eq!(
            below_zero,
            [
                "Map",
                "Crafting",
                "Base Planning",
                "Tools",
                "Encyclopedia",
                "Events"
            ]
        );
    }
}

#[cfg(test)]
mod map_load_invalidation_tests {
    use super::*;

    #[test]
    fn unrelated_data_changes_preserve_pending_map_loads() {
        let (_sender, receiver) = std::sync::mpsc::channel();
        let mut job = Some(receiver);
        let mut generation = 7;
        let mut pending_profile = Some((Some("custom".to_owned()), None));

        assert!(invalidate_map_load_for_data_change(
            false,
            &mut generation,
            &mut job,
            &mut pending_profile,
        ));
        assert_eq!(generation, 7);
        assert!(job.is_some());
        assert_eq!(
            pending_profile.as_ref().and_then(|pair| pair.0.as_deref()),
            Some("custom")
        );

        assert!(invalidate_map_load_for_data_change(
            true,
            &mut generation,
            &mut job,
            &mut pending_profile,
        ));
        assert_eq!(generation, 8);
        assert!(job.is_none());
        assert!(pending_profile.is_none());
    }
}

#[cfg(test)]
mod in_window_switch_tests {
    use super::*;
    // Explicit local integration run: ATLAS_HOME must point to disposable state
    // with independently imported storage.json and storage-below-zero.json.
    #[test]
    #[ignore = "requires ATLAS_TEST_PROFILE_SWITCH and ATLAS_HOME with imported game data"]
    fn round_trip_preserves_root_viewport_and_separates_loaded_game_data() {
        if std::env::var_os("ATLAS_TEST_PROFILE_SWITCH").is_none() {
            return;
        }
        assert!(std::env::var_os("ATLAS_HOME").is_some());
        let ctx = egui::Context::default();
        game_profile::activate(game_profile::Game::Subnautica);
        let mut app = DistributionApp::from_context(&ctx);
        assert_eq!(
            app.atlas.as_ref().unwrap().meta.game(),
            Ok(game_profile::Game::Subnautica)
        );
        let original_root = storage::data_dir();
        let original_catalog = atlas_core::catalog();
        for game in [
            game_profile::Game::BelowZero,
            game_profile::Game::Subnautica,
            game_profile::Game::BelowZero,
        ] {
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                app.switch_game(ctx, game, None)
            });
            assert!(output.viewport_output.values().all(|v| {
                v.commands
                    .iter()
                    .all(|c| !matches!(c, egui::ViewportCommand::Close))
            }));
            assert_eq!(game_profile::active(), game);
            assert_eq!(
                app.atlas
                    .as_ref()
                    .unwrap_or_else(|| panic!(
                        "{}: {:?}; {:?}",
                        game.id(),
                        app.map_error,
                        app.profile_error
                    ))
                    .meta
                    .game(),
                Ok(game)
            );
            assert_eq!(
                assets::loaded_directory(),
                Some(storage::data_dir().as_path())
            );
            assert_eq!(
                original_root == storage::data_dir(),
                game == game_profile::Game::Subnautica
            );
            if game == game_profile::Game::Subnautica {
                assert!(std::ptr::eq(original_catalog, atlas_core::catalog()));
            } else {
                assert!(!std::ptr::eq(original_catalog, atlas_core::catalog()));
            }
        }
    }
}
