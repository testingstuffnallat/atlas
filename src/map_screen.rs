//! Map state, saved-object indexes and inspection.
use super::*;
use crate::ui_polish::HoverTextOnce as _;
mod interaction;
/// Full-depth Y range (metres) the map inventory/filter covers: below the
/// deepest authored terrain to above the surface. One definition so the
/// inventory range, the view-change reset and the restored-view clamp
/// cannot drift apart.
pub(crate) const MAP_DEPTH_MIN_Y: f32 = -2200.0;
pub(crate) const MAP_DEPTH_MAX_Y: f32 = 200.0;
/// Highest Y the small-caves height slice can be centred on; distinct from
/// MAP_DEPTH_MAX_Y because cave slices sit below the surface.
pub(crate) const CAVE_HEIGHT_MAX_Y: f32 = 150.0;
/// Muted map-category palette. These are categorical data colours
/// (one hue per object kind, also used as legend label colours), so
/// they are exempt from the chrome palette – but desaturated toward
/// it, keeping hues distinguishable without the rainbow saturation
/// the category list used to have. Lifepod and Landmark, formerly
/// the same pink, are now rose vs magenta.
pub(crate) mod map_category {
    use eframe::egui::Color32;
    pub(crate) const GEYSER: Color32 = Color32::from_rgb(104, 176, 222);
    pub(crate) const THERMAL_VENT: Color32 = Color32::from_rgb(220, 146, 102);
    pub(crate) const PDA: Color32 = Color32::from_rgb(150, 196, 228);
    pub(crate) const DATA_BOX: Color32 = Color32::from_rgb(238, 215, 154);
    pub(crate) const TIME_CAPSULE: Color32 = Color32::from_rgb(155, 224, 216);
    pub(crate) const EGGS: Color32 = Color32::from_rgb(240, 214, 191);
    pub(crate) const TABLETS: Color32 = Color32::from_rgb(196, 178, 226);
    pub(crate) const PRECURSOR: Color32 = Color32::from_rgb(135, 231, 193);
    pub(crate) const TERRAIN: Color32 = Color32::from_rgb(150, 168, 176);
    pub(crate) const EQUIPMENT: Color32 = Color32::from_rgb(138, 164, 224);
    pub(crate) const FOOD: Color32 = Color32::from_rgb(221, 201, 160);
    pub(crate) const FAUNA: Color32 = Color32::from_rgb(224, 146, 130);
    pub(crate) const FLORA: Color32 = Color32::from_rgb(135, 213, 155);
    pub(crate) const MATERIAL: Color32 = Color32::from_rgb(110, 208, 214);
    pub(crate) const OUTCROP: Color32 = Color32::from_rgb(236, 202, 120);
    pub(crate) const FRAGMENT: Color32 = Color32::from_rgb(172, 138, 218);
    pub(crate) fn base() -> Color32 {
        crate::ui_polish::TEXT()
    }
    pub(crate) const LIFEPOD: Color32 = Color32::from_rgb(218, 122, 158);
    pub(crate) const LARGE_WRECK: Color32 = Color32::from_rgb(222, 178, 128);
    pub(crate) const WRECK: Color32 = Color32::from_rgb(196, 138, 104);
    pub(crate) const LANDMARK: Color32 = Color32::from_rgb(198, 118, 196);
    pub(crate) fn other() -> Color32 {
        crate::ui_polish::MUTED()
    }
}
/// Non-category map marker colours, named for what they encode.
pub(crate) const MAP_SLOT: Color32 = Color32::from_rgb(130, 180, 224);
pub(crate) const MAP_VISITED: Color32 = Color32::from_rgb(140, 155, 165);
pub(crate) const MAP_CRATER: Color32 = Color32::from_rgb(170, 185, 195);
pub(crate) const MAP_GRID: Color32 = Color32::from_rgb(70, 90, 100);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    Pin(usize),
    Object(usize),
    Slot(usize),
    Site(usize),
    SaveObject(usize),
    SaveSlot(usize),
    SaveStructure(usize),
    SaveSignal(usize),
    /// One floor-plan entry of a base or Cyclops: indexes into
    /// `save_map.structures[structure].entries[entry]`.
    BasePiece { structure: usize, entry: usize },
}

/// One Inspect navigation state: map pick, technical-details
/// entity and inspected item id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NavState {
    pub(crate) pick: Option<Pick>,
    pub(crate) inspect_entity: Option<usize>,
    pub(crate) inspect_item: Option<String>,
}

/// Browser-style back/forward history for Inspect. A new
/// navigation clears the forward stack.
#[derive(Clone, Debug, Default)]
pub(crate) struct InspectHistory {
    back: Vec<NavState>,
    forward: Vec<NavState>,
}

impl InspectHistory {
    pub(crate) fn can_back(&self) -> bool {
        !self.back.is_empty()
    }
    pub(crate) fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }
    /// Record leaving `current` for a new navigation.
    pub(crate) fn navigate(&mut self, current: NavState) {
        self.back.push(current);
        self.forward.clear();
    }
    pub(crate) fn go_back(&mut self, current: NavState) -> Option<NavState> {
        let previous = self.back.pop()?;
        self.forward.push(current);
        Some(previous)
    }
    pub(crate) fn go_forward(&mut self, current: NavState) -> Option<NavState> {
        let next = self.forward.pop()?;
        self.back.push(current);
        Some(next)
    }
    pub(crate) fn clear(&mut self) {
        self.back.clear();
        self.forward.clear();
    }
}

/// First click on a base/Cyclops selects the structure (Base or
/// Vehicle Data); clicking a piece of the already-selected
/// structure selects that piece. A different structure always
/// starts at its structure data.
pub(crate) fn click_target(current: Option<Pick>, candidate: Pick) -> Pick {
    if let Pick::BasePiece { structure, .. } = candidate {
        let already = matches!(
            current,
            Some(Pick::SaveStructure(index)) if index == structure
        ) || matches!(
            current,
            Some(Pick::BasePiece { structure: index, .. }) if index == structure
        );
        if !already {
            return Pick::SaveStructure(structure);
        }
    }
    candidate
}
pub(crate) fn pick_after_pin_removal(pick: Option<Pick>, removed: usize) -> Option<Pick> {
    match pick {
        Some(Pick::Pin(i)) if i == removed => None,
        Some(Pick::Pin(i)) if i > removed => Some(Pick::Pin(i - 1)),
        other => other,
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct CustomPin {
    pub(crate) name: String,
    pub(crate) position: [f32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) height: Option<f32>,
    /// Marker colour, persisted in markers.json; older files
    /// without it keep the original gold.
    #[serde(default = "default_pin_color")]
    pub(crate) color: [u8; 3],
}
pub(crate) fn default_pin_color() -> [u8; 3] {
    [248, 197, 95]
}
impl CustomPin {
    pub(crate) fn color32(&self) -> Color32 {
        Color32::from_rgb(self.color[0], self.color[1], self.color[2])
    }
}
/// Background Mesh Depth shading request: cache key, neutral
/// variant, output side and the shaded-pixel receiver.
type MeshDepthPending = (
    String,
    bool,
    usize,
    std::sync::mpsc::Receiver<Result<Vec<Color32>, String>>,
);

/// Scanner Coverage cells keyed by the exact placed-scanner discs
/// they were computed from.
type ScannerCoverageCache = Option<(Vec<([f32; 2], f32)>, Vec<crate::grids::DerivedGridCell>)>;

// Map state owns precomputed visibility/name indexes; avoid rescanning save records during each frame.
/// Identity of the grid a cached biome mesh was built from:
/// map profile root and raster dimensions.
type BiomeMeshKey = (std::path::PathBuf, usize, usize);
type BiomeMeshPending = (
    BiomeMeshKey,
    std::sync::mpsc::Receiver<Option<std::sync::Arc<crate::biome_mesh::BiomeMesh>>>,
);
pub(crate) struct Atlas {
    pub(crate) planning: planning::MapTools,
    pub(crate) placing_site: bool,
    pub(crate) picked_site: Option<[f32; 3]>,
    pub(crate) loaded_search: String,
    pub(crate) marker_scale: f32,
    pub(crate) names: identifiers::Names,
    pub(crate) save: Option<std::sync::Arc<serde_json::Value>>,
    pub(crate) save_object_icons: bool,
    pub(crate) save_floor_plans: bool,
    pub(crate) save_show_interior: bool,
    pub(crate) save_pda_signals: bool,
    pub(crate) save_show_hidden_signals: bool,
    pub(crate) save_map: crate::save_map::Cache,
    pub(crate) save_icons: crate::icon_cache::Cache,
    pub(crate) save_player: bool,
    pub(crate) save_lifepod: bool,
    pub(crate) save_vehicles: bool,
    pub(crate) save_bases: bool,
    pub(crate) save_storage: bool,
    pub(crate) selected_loaded_types: BTreeSet<String>,
    pub(crate) loaded_groups: BTreeMap<String, BTreeMap<String, (String, usize)>>,
    pub(crate) loaded_indices: BTreeMap<String, Vec<usize>>,
    pub(crate) save_regular_indices: Vec<usize>,
    pub(crate) save_entity_indices: Vec<Option<usize>>,
    /// Marker kind per saved object; the colour is resolved at draw
    /// time so a theme change cannot leave stale baked colours.
    pub(crate) save_marker_kinds: Vec<Kind>,
    pub(crate) save_object_layers: Vec<MapLayer>,
    pub(crate) save_slot_layers: Vec<MapLayer>,
    pub(crate) loaded_name_mode: u8,
    pub(crate) separate_layers: bool,
    pub(crate) save_radiation: bool,
    pub(crate) save_slots: bool,
    pub(crate) pins: Vec<CustomPin>,
    pub(crate) placing_pin: bool,
    pub(crate) show_markers: bool,
    pub(crate) show_compass: bool,
    pub(crate) show_scale_bar: bool,
    /// Last pin selection already revealed in the Markers panel;
    /// a change means the panel must highlight/scroll to the new one.
    pub(crate) revealed_pin: Option<usize>,
    pub(crate) goto_marker: Option<[f32; 2]>,
    pub(crate) crater_outline: bool,
    pub(crate) crater_lines: Vec<[[f32; 2]; 2]>,
    pub(crate) cave_height: f32,
    pub(crate) cave_intervals: maps::CaveIntervals,
    pub(crate) batches: BTreeMap<[i32; 3], String>,
    pub(crate) meta: Metadata,
    pub(crate) map_biomes: Vec<u8>,
    pub(crate) map_data_root: std::path::PathBuf,
    /// Active composed-view artifacts. Grids, mesh and textures are
    /// independent; placeholder views stand in with no grids.
    pub(crate) grids_available: bool,
    pub(crate) mesh_available: bool,
    pub(crate) terrain_textures_available: bool,
    pub(crate) selected_terrain_grids: Option<String>,
    pub(crate) selected_terrain_mesh: Option<String>,
    pub(crate) objects: Vec<Placement>,
    pub(crate) slots: Vec<Slot>,
    pub(crate) maps: Vec<maps::MapView>,
    pub(crate) profile_cache: Option<crate::map_profile_view::CachedMapProfile>,
    pub(crate) layer: MapLayer,
    pub(crate) depth_view: bool,
    pub(crate) biome_map: bool,
    pub(crate) terrain_colours: bool,
    pub(crate) terrain_lod: bool,
    pub(crate) trim_map_edge: bool,
    pub(crate) map_render_debug: debug::MapRenderDebug,
    /// Settings → Debug Test Area button and framing, synced
    /// from the persisted debug options each frame.
    pub(crate) test_area: debug::TestArea,
    /// Settings → Debug Show Counts, synced each frame.
    pub(crate) show_counts: bool,
    /// Trim mask texture with the background colour baked into it;
    /// rebuilt when the theme colour changes.
    pub(crate) trim_texture: Option<(Color32, egui::TextureHandle)>,
    pub(crate) render_floating_island: bool,
    pub(crate) floating_island_bounds: Option<[f32; 4]>,
    pub(crate) alternate_surface: Option<maps::MapView>,
    pub(crate) surface_has_island: bool,
    /// Settings → Unfinished → Mesh Depth. The Map Options
    /// Mesh Depth toggle is only shown while this is on.
    /// Settings → Unfinished → Biome Mesh. The Map Options
    /// Biome Mesh toggle is only shown while this is on.
    pub(crate) biome_mesh_enabled: bool,
    /// Map Options choice; defaults on so the reconstructed
    /// polygons are used as soon as the feature is enabled.
    pub(crate) biome_mesh_use: bool,
    pub(crate) biome_mesh: Option<std::sync::Arc<crate::biome_mesh::BiomeMesh>>,
    biome_mesh_key: Option<BiomeMeshKey>,
    biome_mesh_pending: Option<BiomeMeshPending>,
    biome_mesh_failed: Option<BiomeMeshKey>,
    pub(crate) mesh_depth_enabled: bool,
    /// Map Options choice; defaults on so a valid sidecar is used
    /// as soon as the feature is enabled.
    pub(crate) mesh_depth_use: bool,
    pub(crate) mesh_sidecar: Option<std::sync::Arc<crate::mesh_depth::Sidecar>>,
    pub(crate) mesh_status: crate::mesh_depth::Status,
    mesh_discovery_stamp: Option<String>,
    mesh_texture: Option<(String, bool, egui::TextureHandle)>,
    mesh_pending: Option<MeshDepthPending>,
    mesh_failed: Option<(String, String)>,
    pub(crate) only_current_layer: bool,
    pub(crate) biome_highlights: bool,
    pub(crate) biome_borders: bool,
    pub(crate) hover_biome: Option<usize>,
    pub(crate) hover_highlight: Option<egui::TextureHandle>,
    pub(crate) group_markers: bool,
    pub(crate) inspect_entity: Option<usize>,
    /// Inspected saved item id (inspect_items), when Item Data
    /// is showing over the current pick.
    pub(crate) inspect_item: Option<String>,
    pub(crate) inspect_history: InspectHistory,
    pub(crate) tech_info: serde_json::Value,
    pub(crate) highlight: Option<egui::TextureHandle>,
    pub(crate) object_layers: Vec<MapLayer>,
    pub(crate) slot_layers: Vec<MapLayer>,
    pub(crate) draw_objects: Vec<usize>,
    pub(crate) draw_slots: Vec<usize>,
    pub(crate) marker_grid: f32,
    pub(crate) inventory_layer: Option<MapLayer>,
    pub(crate) start_texture: egui::TextureHandle,
    pub(crate) start_area: bool,
    pub(crate) object_renders_enabled: bool,
    pub(crate) alien_arches_enabled: bool,
    pub(crate) brine_pools_enabled: bool,
    pub(crate) render_wrecks: bool,
    pub(crate) render_lifepods: bool,
    pub(crate) render_props: bool,
    pub(crate) object_textures: bool,
    pub(crate) alien_bases: bool,
    pub(crate) degasi_bases: bool,
    pub(crate) alien_base_textures: bool,
    pub(crate) degasi_base_textures: bool,
    pub(crate) base_models: structures::Models,
    pub(crate) aurora_visible: bool,
    pub(crate) aurora_exploded: bool,
    pub(crate) aurora_texture: bool,
    pub(crate) aurora_models: aurora::Projections,
    pub(crate) aurora_shape: Footprint,
    pub(crate) overlays: overlays::Overlays,
    pub(crate) show_temperature: bool,
    pub(crate) selected_biome: Option<usize>,
    pub(crate) biome_inventory: Inventory,
    pub(crate) inventory_range: [f32; 2],
    pub(crate) groups: Vec<(Kind, String, Vec<usize>, usize, usize)>,
    /// Lowercase search haystack per group, parallel to `groups`:
    /// built once so filtering never lowercases every row per frame.
    pub(crate) group_search: Vec<String>,
    pub(crate) object_counts: Vec<usize>,
    pub(crate) global_slot_counts: BTreeMap<(u32, u32), usize>,
    pub(crate) selected: BTreeSet<usize>,
    pub(crate) search: String,
    pub(crate) object_category_saved_open: BTreeMap<String, bool>,
    pub(crate) object_categories_expand: Option<bool>,
    pub(crate) filters: filters::TypeFilters,
    pub(crate) left_panel: crate::ui_polish::HideablePanel,
    pub(crate) right_panel: crate::ui_polish::HideablePanel,
    pub(crate) small_caves: bool,
    pub(crate) biome_step: MapLayer,
    pub(crate) cave_step: usize,
    pub(crate) placed: bool,
    pub(crate) spawn: bool,
    pub(crate) all_slots: bool,
    pub(crate) grids: crate::grids::MapGrids,
    pub(crate) cave_batch_cells: Vec<crate::grids::CaveBatchCell>,
    /// Import tile footprints, loaded lazily the first time the
    /// Grids section checks availability or the grid draws. Outer
    /// None means not tried yet; inner None means no usable tile
    /// index in this import.
    pub(crate) import_tiles: Option<Option<Vec<crate::grids::ImportTile>>>,
    /// Derived optional-grid cells, computed once on first use.
    /// Outer None means not tried yet; inner None means the import
    /// does not carry the data that grid needs.
    pub(crate) height_slice_cells: Option<Option<Vec<crate::grids::DerivedGridCell>>>,
    pub(crate) world_edge_cells: Option<Option<Vec<crate::grids::DerivedGridCell>>>,
    pub(crate) spawn_density_cells: Option<Vec<crate::grids::DerivedGridCell>>,
    /// Scanner Coverage cells keyed by the exact placed-scanner
    /// discs they were computed from, so exact union-area geometry
    /// is not recomputed every frame or 3D scene build.
    pub(crate) scanner_coverage_cache: ScannerCoverageCache,
    pub(crate) min_y: f32,
    pub(crate) max_y: f32,
    pub(crate) center: [f32; 2],
    pub(crate) zoom: f32,
    pub(crate) goto: [f32; 2],
    pub(crate) goto_text: [String; 2],
    pub(crate) pick: Option<Pick>,
    pub(crate) visible_objects: Vec<usize>,
    pub(crate) visible_slots: Vec<usize>,
    pub(crate) dirty: bool,
    pub(crate) visited: BTreeSet<String>,
    pub(crate) status: String,
}
/// One lowercase haystack for a map object group: category, display
/// name, and every member type's name/tech/internal id.
pub(crate) fn group_haystack(
    category: &str,
    name: &str,
    members: impl Iterator<Item = String>,
) -> String {
    let mut haystack = format!("{}\n{}", category.to_lowercase(), name.to_lowercase());
    for member in members {
        haystack.push('\n');
        haystack.push_str(&member.to_lowercase());
    }
    haystack
}
// A category match includes every type in it; IDs remain searchable in either naming mode.
pub(crate) fn loaded_matches(query: &str, category: &str, key: &str, name: &str) -> bool {
    query.is_empty()
        || [category, key, name]
            .iter()
            .any(|value| value.to_lowercase().contains(query))
}
pub(crate) fn saved_position(object: &serde_json::Value) -> [f32; 3] {
    std::array::from_fn(|i| object["position"][i].as_f64().unwrap_or_default() as f32)
}
/// Inventory rows belong to the selected owner, never a global fallback.
pub(crate) fn inventory_rows(ui: &mut egui::Ui, items: &[serde_json::Value]) {
    let mut counts = BTreeMap::<&str, usize>::new();
    for item in items {
        *counts
            .entry(item.as_str().unwrap_or("Unknown item"))
            .or_default() += 1;
    }
    if counts.is_empty() {
        ui.weak("No items.");
    }
    for (name, count) in counts {
        ui.label(crate::format::quantity(name, count));
    }
}
pub(crate) fn color(i: usize) -> Color32 {
    let palette = [
        [47, 118, 133],
        [45, 90, 74],
        [119, 93, 94],
        [85, 108, 144],
        [95, 83, 125],
        [75, 112, 173],
        [45, 99, 111],
        [109, 151, 161],
        [125, 65, 45],
        [67, 77, 88],
        [133, 110, 62],
        [13, 33, 48],
        [65, 105, 100],
        [151, 133, 96],
        [111, 49, 70],
        [96, 112, 106],
        [111, 111, 70],
        [83, 49, 73],
        [79, 95, 103],
    ];
    let c = palette[i % palette.len()];
    Color32::from_rgb(c[0], c[1], c[2])
}
pub(crate) fn kind_color(k: Kind) -> Color32 {
    use map_category as c;
    match k {
        Kind::Geyser => c::GEYSER,
        Kind::ThermalVent => c::THERMAL_VENT,
        Kind::PDA => c::PDA,
        Kind::DataBox => c::DATA_BOX,
        Kind::TimeCapsule => c::TIME_CAPSULE,
        Kind::Eggs => c::EGGS,
        Kind::Tablets => c::TABLETS,
        Kind::Precursor => c::PRECURSOR,
        Kind::Terrain => c::TERRAIN,
        Kind::Equipment => c::EQUIPMENT,
        Kind::Food => c::FOOD,
        Kind::Fauna => c::FAUNA,
        Kind::Flora => c::FLORA,
        Kind::Material => c::MATERIAL,
        Kind::Outcrop => c::OUTCROP,
        Kind::Fragment => c::FRAGMENT,
        Kind::Base => c::base(),
        Kind::Lifepod => c::LIFEPOD,
        Kind::LargeWreck => c::LARGE_WRECK,
        Kind::Wreck => c::WRECK,
        Kind::Landmark => c::LANDMARK,
        Kind::Other => c::other(),
    }
}
/// Resolve a requested map layer to a main biome layer, or `None` if it
/// is not one. Layer 0 (land/ice) resolves to the surface layer, which
/// includes land; layers 6 (height slice) and 7 (small caves) are modes
/// of their own, not biome layers.
pub(crate) fn resolve_biome_layer(requested: usize) -> Option<MapLayer> {
    match requested {
        0 => Some(MapLayer::Surface),
        1..=5 => MapLayer::from_index(requested),
        _ => None,
    }
}
pub(crate) fn state_path() -> Option<std::path::PathBuf> {
    Some(game_profile::state_dir().join("visited.json"))
}

#[derive(Default, serde::Deserialize)]
pub(crate) struct Footprint {
    pub(crate) polygons: Vec<Vec<[f32; 2]>>,
    #[serde(default)]
    pub(crate) intact_polygons: Vec<Vec<[f32; 2]>>,
    #[serde(skip)]
    pub(crate) fill: std::sync::OnceLock<[Vec<[[f32; 2]; 3]>; 2]>,
    #[serde(skip)]
    pub(crate) degraded: std::sync::OnceLock<[bool; 2]>,
}
impl Footprint {
    fn checked(&self) -> [(Vec<[[f32; 2]; 3]>, bool); 2] {
        [
            aurora::triangulate_checked(if self.intact_polygons.is_empty() {
                &self.polygons
            } else {
                &self.intact_polygons
            }),
            aurora::triangulate_checked(&self.polygons),
        ]
    }
    pub(crate) fn triangles(&self, exploded: bool) -> &[[[f32; 2]; 3]] {
        &self
            .fill
            .get_or_init(|| self.checked().map(|(triangles, _)| triangles))[usize::from(exploded)]
    }
    pub(crate) fn triangulation_degraded(&self, exploded: bool) -> bool {
        self.degraded
            .get_or_init(|| self.checked().map(|(_, degraded)| degraded))[usize::from(exploded)]
    }
}
pub(crate) struct ObjectRow {
    pub(crate) name: String,
    pub(crate) ids: Vec<usize>,
    pub(crate) placed: usize,
    pub(crate) slots: usize,
}
/// Dual-action row, kept deliberately: clicking the label
/// selects/inspects (or expands a category), the checkbox on the
/// right toggles visibility. `hint` says so in both tooltips, and the
/// full label is always in the hover text for truncated rows.
pub(crate) fn right_check(
    ui: &mut egui::Ui,
    label: &str,
    checked: &mut bool,
    color: Color32,
    inspected: bool,
    hint: &str,
) -> (bool, bool) {
    ui.horizontal_top(|ui| {
        let height = crate::ui_polish::row_height(ui);
        // Checkbox pinned to the right edge with a minimum 28x28
        // target; the label takes the rest and wraps when enabled,
        // rather than truncating distinguishing text.
        let gap = ui.spacing().item_spacing.x;
        let width = (ui.available_width() - crate::ui_polish::RIGHT_CHECKBOX_TARGET - gap).max(0.0);
        // Whole row clicks like the name, including the empty
        // space beside a short label. The sense sits behind both,
        // so the checkbox keeps its own click and the label keeps
        // its hover text.
        let row_height = height.max(crate::ui_polish::list_label_height(
            ui,
            egui::RichText::new(label),
            width,
        ));
        let row_rect = egui::Rect::from_min_size(
            ui.cursor().min,
            egui::vec2(ui.available_width().max(0.0), row_height),
        );
        let row_response = ui
            .interact(row_rect, ui.next_auto_id(), egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let label_response = crate::ui_polish::list_label(
            ui,
            width,
            egui::RichText::new(label).color(if inspected {
                crate::ui_polish::GOLD()
            } else {
                color
            }),
            &format!("{label}\n{hint}"),
        );
        let checkbox =
            crate::ui_polish::right_checkbox(ui, checked, row_height).hover_text_once(hint);
        #[cfg(test)]
        if ui.clip_rect().y_range().contains(checkbox.rect.center().y) {
            assert!(
                ui.clip_rect().x_range().contains(checkbox.rect.center().x),
                "Checkbox outside panel"
            );
            assert!(
                checkbox.rect.width() >= crate::ui_polish::RIGHT_CHECKBOX_TARGET
                    && checkbox.rect.height() >= crate::ui_polish::RIGHT_CHECKBOX_TARGET,
                "Right checkbox target below 28x28: {:?}",
                checkbox.rect
            );
        }
        (
            checkbox.changed(),
            label_response.clicked() || row_response.clicked(),
        )
    })
    .inner
}

/// Order-preserving parallel map for startup classification; falls back to
/// serial for small inputs. Map construction still needs the egui context
/// for textures, so this is the safe subset of off-UI-thread loading.
fn parallel_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(4);
    if workers <= 1 || items.len() < 4096 {
        return items.iter().map(f).collect();
    }
    let chunk = items.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks(chunk)
            .map(|part| scope.spawn(|| part.iter().map(&f).collect::<Vec<_>>()))
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("classification worker"))
            .collect()
    })
}

impl Atlas {
    pub(crate) fn from_context(ctx: &egui::Context) -> Self {
        // Theme (including base item spacing) is applied by the app;
        // loading map data must not change the app's density.
        let text_size = ctx.style().text_styles[&egui::TextStyle::Body].size;
        crate::app::apply_atlas_theme(ctx, text_size);
        let meta: Metadata =
            serde_json::from_str(assets::text("metadata.json")).expect("Validated game metadata");
        let objects = placements(assets::bytes("objects.bin")).unwrap();
        let slots = slots(assets::bytes("slots.bin")).unwrap();
        let batch_list: Vec<CaveBatch> =
            serde_json::from_str(assets::text("cave-batches.json")).unwrap();
        let cave_batch_cells = crate::grids::cave_batch_cells(&batch_list);
        let batches: BTreeMap<_, _> = batch_list.into_iter().map(|b| (b.batch, b.biome)).collect();
        // Core grids are legacy only; the composed view selected by
        // the app replaces them. With none, placeholder views keep
        // the world usable until a selection is applied.
        let core_grids = assets::has_grids() && meta.width > 0;
        let (meta, cave_intervals, maps, crater_lines, core_biomes) = if core_grids {
            let cave_intervals = maps::CaveIntervals::load();
            let mut maps = maps::load(ctx, &meta, &batches, &cave_intervals);
            let crater_lines = maps::crater_outline(&meta);
            maps.push(cave_intervals.view(ctx, &meta, &batches, -100.0));
            let biomes = assets::bytes("biomes.bin").to_vec();
            (meta, cave_intervals, maps, crater_lines, biomes)
        } else {
            let (width, height, biomes, cave_intervals, views) =
                crate::map_profile_view::placeholder_prepared(&meta, &batches)
                    .expect("Placeholder Terrain Grid");
            let mut meta = meta;
            meta.width = width;
            meta.height = height;
            let mut maps: Vec<_> = views
                .into_iter()
                .map(|view| view.upload(ctx, &meta))
                .collect();
            maps.push(cave_intervals.view(ctx, &meta, &batches, -100.0));
            (meta, cave_intervals, maps, Vec::new(), biomes)
        };
        // Corrupt pins/visited are backed up and reported by load_state,
        // not silently emptied and overwritten on exit.
        let pins = state_path()
            .map(|p| persistence::load_state(&p.with_file_name("markers.json"), Vec::new()))
            .unwrap_or_default();
        let classify = |position, tag: Option<&str>| {
            let layer = classify_layer(&meta, &batches, position, tag);
            if layer == MapLayer::Surface
                && cave_intervals.small_group(&meta, position, tag).is_some()
            {
                MapLayer::SmallCaves
            } else {
                layer
            }
        };
        let object_layers: Vec<_> = parallel_map(&objects, |p| classify(p.position, None));
        let slot_layers: Vec<_> = parallel_map(&slots, |s| {
            classify(
                s.position,
                meta.slot_biomes
                    .get(&s.biome.to_string())
                    .map(String::as_str),
            )
        });
        let mask = assets::optional_bytes("lifepod-start-mask.bin").unwrap_or(&[]);
        let pixels = (0..512 * 512)
            .map(|i| mask.get(i).copied().unwrap_or(0))
            .map(|b| {
                if b > 0 {
                    Color32::from_rgba_unmultiplied(218, 122, 158, 145)
                } else {
                    Color32::TRANSPARENT
                }
            })
            .collect();
        let start_texture = ctx.load_texture(
            "Lifepod valid starts",
            egui::ColorImage::new([512, 512], pixels),
            egui::TextureOptions::NEAREST,
        );
        let layer_objects: Vec<_> = objects
            .iter()
            .enumerate()
            .filter(|(i, _)| object_layers[*i] == MapLayer::Surface)
            .map(|(_, p)| *p)
            .collect();
        let layer_slots: Vec<_> = slots
            .iter()
            .enumerate()
            .filter(|(i, _)| slot_layers[*i] == MapLayer::Surface)
            .map(|(_, p)| *p)
            .collect();
        let biome_inventory = inventory_for_regions(
            &meta,
            &maps[MapLayer::Surface.index()].regions,
            &maps[MapLayer::Surface.index()].names,
            &layer_objects,
            &layer_slots,
            MAP_DEPTH_MIN_Y,
            MAP_DEPTH_MAX_Y,
        );
        let mut group: BTreeMap<(Kind, String), Vec<usize>> = BTreeMap::new();
        for (i, e) in meta.types.iter().enumerate() {
            group
                .entry((kind(e), display_name(e).to_owned()))
                .or_default()
                .push(i);
        }
        let mut counts = vec![0; meta.types.len()];
        for p in &objects {
            counts[p.entity] += 1;
        }
        let mut slot_counts: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        for slot in &slots {
            if slot.density > 0.0 {
                *slot_counts.entry((slot.biome, slot.mask)).or_default() += 1;
            }
        }
        let groups: Vec<(Kind, String, Vec<usize>, usize, usize)> = group
            .into_iter()
            .map(|((kind, name), ids)| {
                let n = ids.iter().map(|i| counts[*i]).sum();
                let possible = slot_counts
                    .iter()
                    .filter(|((biome, mask), _)| {
                        meta.candidates.get(&biome.to_string()).is_some_and(|cs| {
                            cs.iter().any(|c| {
                                c.count > 0
                                    && ids.contains(&c.entity)
                                    && c.slot < 32
                                    && mask & (1u32 << c.slot) != 0
                            })
                        })
                    })
                    .map(|(_, count)| count)
                    .sum();
                (kind, name, ids, n, possible)
            })
            .collect();
        let mut visited = state_path()
            .map(|p| persistence::load_state(&p, BTreeSet::new()))
            .unwrap_or_default();
        let mut overlays = overlays::Overlays::new(ctx, &meta, &batches);
        overlays.link_placements(&meta, &objects, &mut visited);
        let capabilities = meta.capabilities();
        let names = identifiers::Names::load();
        let group_search = groups
            .iter()
            .map(|(kind, name, ids, _, _)| {
                group_haystack(
                    kind.label(),
                    name,
                    ids.iter().flat_map(|i| {
                        let entity = &meta.types[*i];
                        [
                            entity.name.clone(),
                            entity.tech.clone(),
                            names.internal(entity),
                        ]
                    }),
                )
            })
            .collect();
        Self {
            planning: Default::default(),
            placing_site: false,
            picked_site: None,
            names,
            save: None,
            save_object_icons: true,
            save_floor_plans: true,
            save_show_interior: true,
            save_pda_signals: true,
            save_show_hidden_signals: true,
            save_map: Default::default(),
            save_icons: Default::default(),
            loaded_search: String::new(),
            marker_scale: 1.0,
            save_player: true,
            save_lifepod: true,
            save_vehicles: true,
            save_bases: true,
            save_storage: true,
            selected_loaded_types: BTreeSet::new(),
            loaded_groups: BTreeMap::new(),
            loaded_indices: BTreeMap::new(),
            save_regular_indices: Vec::new(),
            save_entity_indices: Vec::new(),
            save_marker_kinds: Vec::new(),
            save_object_layers: Vec::new(),
            save_slot_layers: Vec::new(),
            loaded_name_mode: 0,
            separate_layers: false,
            save_radiation: true,
            save_slots: false,
            pins,
            placing_pin: false,
            show_markers: true,
            show_compass: true,
            show_scale_bar: true,
            revealed_pin: None,
            goto_marker: None,
            crater_outline: false,
            crater_lines,
            cave_height: -100.0,
            cave_intervals,
            batches,
            map_biomes: core_biomes,
            grids_available: core_grids,
            mesh_available: false,
            terrain_textures_available: false,
            selected_terrain_grids: None,
            selected_terrain_mesh: None,
            map_data_root: assets::loaded_directory()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(storage::data_dir),
            meta,
            objects,
            slots,
            maps,
            profile_cache: None,
            layer: MapLayer::Surface,
            depth_view: true,
            biome_map: true,
            terrain_colours: false,
            terrain_lod: true,
            trim_map_edge: false,
            map_render_debug: debug::MapRenderDebug::Off,
            test_area: debug::TestArea::default(),
            show_counts: false,
            trim_texture: None,
            render_floating_island: true,
            floating_island_bounds: None,
            alternate_surface: None,
            surface_has_island: true,
            biome_mesh_enabled: false,
            biome_mesh_use: true,
            biome_mesh: None,
            biome_mesh_key: None,
            biome_mesh_pending: None,
            biome_mesh_failed: None,
            mesh_depth_enabled: false,
            mesh_depth_use: true,
            mesh_sidecar: None,
            mesh_status: crate::mesh_depth::Status::Missing,
            mesh_discovery_stamp: None,
            mesh_texture: None,
            mesh_pending: None,
            mesh_failed: None,
            only_current_layer: false,
            biome_highlights: true,
            biome_borders: false,
            hover_biome: None,
            hover_highlight: None,
            group_markers: false,
            inspect_entity: None,
            inspect_item: None,
            inspect_history: InspectHistory::default(),
            tech_info: serde_json::from_str(assets::text("tech-info.json"))
                .expect("Game TechType information"),
            highlight: None,
            object_layers,
            slot_layers,
            draw_objects: Vec::new(),
            draw_slots: Vec::new(),
            marker_grid: 0.0,
            inventory_layer: Some(MapLayer::Surface),
            start_texture,
            start_area: false,
            object_renders_enabled: false,
            alien_arches_enabled: false,
            brine_pools_enabled: false,
            overlays,
            render_wrecks: false,
            render_lifepods: false,
            render_props: false,
            object_textures: false,
            alien_bases: false,
            degasi_bases: false,
            alien_base_textures: false,
            degasi_base_textures: false,
            base_models: Default::default(),
            aurora_visible: capabilities.aurora,
            aurora_exploded: true,
            aurora_texture: false,
            aurora_models: Default::default(),
            aurora_shape: assets::optional_bytes("aurora-shape.json")
                .and_then(|b| serde_json::from_slice(b).ok())
                .unwrap_or_default(),
            show_temperature: false,
            selected_biome: None,
            biome_inventory,
            inventory_range: [MAP_DEPTH_MIN_Y, MAP_DEPTH_MAX_Y],
            groups,
            group_search,
            object_counts: counts,
            global_slot_counts: slot_counts,
            selected: BTreeSet::new(),
            search: String::new(),
            object_category_saved_open: Default::default(),
            object_categories_expand: None,
            filters: filters::TypeFilters::load(),
            // Wider than the shared list default so paired
            // controls such as the Aurora Before/After explosion
            // buttons fit on one line without wrapping.
            left_panel: crate::ui_polish::HideablePanel::new(360.0),
            right_panel: crate::ui_polish::HideablePanel::new(
                crate::ui_polish::INSPECTOR_SIDEBAR.default,
            ),
            small_caves: false,
            biome_step: MapLayer::Surface,
            cave_step: 0,
            placed: true,
            spawn: true,
            all_slots: false,
            grids: crate::grids::MapGrids::default(),
            cave_batch_cells,
            import_tiles: None,
            height_slice_cells: None,
            world_edge_cells: None,
            spawn_density_cells: None,
            scanner_coverage_cache: None,
            min_y: -10000.0,
            max_y: 10000.0,
            center: [0.0, 0.0],
            zoom: 1.0,
            goto: [0.0, 0.0],
            goto_text: [String::new(), String::new()],
            pick: None,
            visible_objects: Vec::new(),
            visible_slots: Vec::new(),
            dirty: true,
            visited,
            status: String::new(),
        }
    }
    /// Remove a marker, keeping the selection on the same marker.
    pub(crate) fn remove_pin(&mut self, index: usize) {
        if index >= self.pins.len() {
            return;
        }
        self.pins.remove(index);
        self.pick = pick_after_pin_removal(self.pick, index);
    }
    pub(crate) fn nav_state(&self) -> NavState {
        NavState {
            pick: self.pick,
            inspect_entity: self.inspect_entity,
            inspect_item: self.inspect_item.clone(),
        }
    }
    fn apply_nav(&mut self, state: NavState) {
        self.pick = state.pick;
        self.inspect_entity = state.inspect_entity;
        self.inspect_item = state.inspect_item;
    }
    /// Navigate Inspect to a new state, recording history.
    /// Navigating to the current state is a no-op.
    pub(crate) fn navigate_to(&mut self, next: NavState) {
        let current = self.nav_state();
        if current == next {
            return;
        }
        self.inspect_history.navigate(current);
        self.apply_nav(next);
    }
    pub(crate) fn navigate_pick(&mut self, pick: Option<Pick>) {
        let inspect_entity = match pick {
            Some(Pick::Object(i)) => self.objects.get(i).map(|object| object.entity),
            _ => None,
        };
        self.navigate_to(NavState {
            pick,
            inspect_entity,
            inspect_item: None,
        });
    }
    pub(crate) fn navigate_item(&mut self, item_id: String) {
        let mut next = self.nav_state();
        next.inspect_item = Some(item_id);
        self.navigate_to(next);
    }
    pub(crate) fn history_back(&mut self) {
        if let Some(previous) = self.inspect_history.go_back(self.nav_state()) {
            self.apply_nav(previous);
        }
    }
    pub(crate) fn history_forward(&mut self) {
        if let Some(next) = self.inspect_history.go_forward(self.nav_state()) {
            self.apply_nav(next);
        }
    }
    /// Resolve a raw map candidate to the unified selection for
    /// its entity: a signal or saved-object icon belonging to a
    /// floor-plan structure selects that structure, and a base
    /// piece candidate follows first-click structure selection.
    pub(crate) fn resolve_candidate(&self, candidate: Pick) -> Pick {
        let resolved = match candidate {
            Pick::SaveSignal(index) => self
                .save_map
                .signals
                .get(index)
                .and_then(|signal| signal.owner_id.as_deref())
                .and_then(|owner| {
                    self.save_map
                        .structures
                        .iter()
                        .position(|structure| structure.id == owner)
                        .map(Pick::SaveStructure)
                        .or_else(|| {
                            self.save_map
                                .objects
                                .iter()
                                .find(|object| object.id == owner)
                                .map(|object| Pick::SaveObject(object.index))
                        })
                })
                .unwrap_or(candidate),
            Pick::SaveObject(index) => self
                .save
                .as_ref()
                .and_then(|save| save["map_objects"][index]["id"].as_str())
                .and_then(|id| {
                    self.save_map
                        .structures
                        .iter()
                        .position(|structure| structure.id == id)
                        .map(Pick::SaveStructure)
                })
                .unwrap_or(candidate),
            other => other,
        };
        click_target(self.pick, resolved)
    }
    /// Rebuild the loaded-object index only when a new immutable snapshot arrives.
    // Rebuild save-derived indexes only when the snapshot or naming mode changes.
    pub(crate) fn set_save(&mut self, save: Option<std::sync::Arc<serde_json::Value>>) {
        let same_snapshot = match (&self.save, &save) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same_snapshot
            && self.loaded_name_mode
                == (self.names.show_techtype as u8 | (self.names.show_techtype_id as u8) << 1)
        {
            return;
        }
        let previous_folder = self.save.as_ref().and_then(|s| s["folder"].as_str());
        let next_folder = save.as_ref().and_then(|s| s["folder"].as_str());
        if save.is_none() || previous_folder != next_folder {
            self.selected_loaded_types.clear();
        }
        self.loaded_name_mode =
            self.names.show_techtype as u8 | (self.names.show_techtype_id as u8) << 1;
        self.loaded_groups.clear();
        self.loaded_indices.clear();
        self.save_regular_indices.clear();
        self.save_entity_indices.clear();
        self.save_marker_kinds.clear();
        self.save_object_layers.clear();
        self.save_slot_layers.clear();
        // Class-ID lookup avoids a full prefab catalog scan for every saved object.
        let entities: BTreeMap<_, _> = self
            .meta
            .types
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.as_str(), i))
            .collect();
        if let Some(snapshot) = &save {
            for (i, object) in snapshot["map_objects"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                let layer = self.saved_layer(saved_position(object), None);
                self.save_object_layers.push(layer);
                let entity_index = entities
                    .get(object["class_id"].as_str().unwrap_or_default())
                    .copied();
                self.save_entity_indices.push(entity_index);
                let capsule = object["category"].as_str() == Some("Time capsule")
                    || object["object_kind"].as_str() == Some("Time capsule")
                    || entity_index.is_some_and(|i| kind(&self.meta.types[i]) == Kind::TimeCapsule);
                let fallback = match object["category"].as_str() {
                    Some("Lifepod") => Kind::Lifepod,
                    Some("Base / constructed" | "Storage") => Kind::Base,
                    Some("Vehicle") => Kind::Equipment,
                    Some("Time capsule") => Kind::TimeCapsule,
                    _ => Kind::Other,
                };
                self.save_marker_kinds.push(if capsule {
                    Kind::TimeCapsule
                } else {
                    entity_index
                        .map(|i| kind(&self.meta.types[i]))
                        .unwrap_or(fallback)
                });
                if object["category"].as_str() != Some("Loaded Slots") && !capsule {
                    self.save_regular_indices.push(i);
                    continue;
                }
                let id = object["class_id"].as_str().unwrap_or_default();
                let entity = entity_index.map(|i| &self.meta.types[i]);
                let key = if capsule {
                    "tech:TimeCapsule".to_owned()
                } else {
                    entity
                        .filter(|e| !e.tech.is_empty() && e.tech != "None")
                        .map(|e| format!("tech:{}", e.tech))
                        .unwrap_or_else(|| format!("prefab:{id}"))
                };
                let category = if capsule {
                    Some(Kind::TimeCapsule.label())
                } else {
                    entity.map(|e| kind(e).label())
                }
                .unwrap_or("Other")
                .to_owned();
                let label = entity.map(|e| self.names.label(e)).unwrap_or_else(|| {
                    object["name"]
                        .as_str()
                        .unwrap_or("Unknown prefab")
                        .to_owned()
                });
                self.loaded_groups
                    .entry(category)
                    .or_default()
                    .entry(key.clone())
                    .or_insert((label, 0))
                    .1 += 1;
                self.loaded_indices.entry(key).or_default().push(i);
            }
        }
        if let Some(snapshot) = &save {
            for slot in snapshot["slots"].as_array().into_iter().flatten() {
                let tag = slot["biome"]
                    .as_u64()
                    .and_then(|biome| self.meta.slot_biomes.get(&biome.to_string()));
                let layer = self.saved_layer(saved_position(slot), tag.map(String::as_str));
                self.save_slot_layers.push(layer);
            }
        }
        if !same_snapshot {
            self.pick = None;
            self.inspect_item = None;
            self.inspect_history.clear();
            let mut save_map = std::mem::take(&mut self.save_map);
            save_map.set_snapshot(save.as_deref(), |position| self.saved_layer(position, None));
            self.save_map = save_map;
        }
        self.save = save;
    }
    pub(crate) fn saved_layer(&self, position: [f32; 3], tag: Option<&str>) -> MapLayer {
        let layer = classify_layer(&self.meta, &self.batches, position, tag);
        if layer == MapLayer::Surface
            && self
                .cave_intervals
                .small_group(&self.meta, position, tag)
                .is_some()
        {
            MapLayer::SmallCaves
        } else {
            layer
        }
    }
    /// Whether a floor-plan structure's category toggle is on.
    /// Floor Plans alone used to paint every structure, so vehicle,
    /// Lifepod and constructable name tags stayed on the map with
    /// Vehicles, Lifepod, PDA Signals and Object Icons all off.
    /// A base plan's own toggle is Floor Plans; standalone
    /// constructables are Base Parts.
    pub(crate) fn structure_kind_enabled(&self, kind: &str) -> bool {
        structure_kind_enabled(kind, self.save_vehicles, self.save_lifepod, self.save_bases)
    }
    pub(crate) fn saved_kind_enabled(&self, kind: &str) -> bool {
        match kind {
            "Player" => self.save_player,
            "Lifepod" => self.save_lifepod,
            "Vehicle" => self.save_vehicles,
            "Base / constructed" => self.save_bases,
            "Storage" => self.save_storage,
            _ => true,
        }
    }
    // Apply depth/layer rules consistently to saved objects and authored placements.
    pub(crate) fn saved_position_visible(
        &self,
        position: [f32; 3],
        layer: MapLayer,
        kind: &str,
    ) -> bool {
        position[1] >= self.min_y
            && position[1] <= self.max_y
            && ((!self.separate_layers && matches!(kind, "Player" | "Vehicle"))
                || self.in_layer(position, layer, None))
    }
    pub(crate) fn save_dim_alpha(
        &self,
        position: [f32; 3],
        y_range: [f32; 2],
        layer: MapLayer,
        hidden_in_pda: bool,
        emphasised: bool,
    ) -> f32 {
        let in_depth = y_range[1] >= self.min_y && y_range[0] <= self.max_y;
        crate::save_map::dim_alpha(
            in_depth,
            self.in_layer(position, layer, None),
            hidden_in_pda,
            emphasised,
        )
    }
    pub(crate) fn ensure_save_map_imported(&mut self) {
        if self.save.is_some() && (self.save_floor_plans || self.save_pda_signals) {
            let root = crate::storage::data_dir();
            self.save_map
                .ensure_imported(&root, self.save_floor_plans, self.save_pda_signals);
        }
    }
    /// Show a main biome layer (1–5; 0 is land, which the surface layer
    /// already includes). `layer` and `biome_step` must stay equal: the
    /// map GUI re-derives `layer = biome_step` every frame, so setting
    /// only one (or an off-by-one step) silently shows another layer.
    /// Returns false, changing nothing, for the height-slice/small-cave
    /// layers (6/7) and anything out of range.
    pub(crate) fn set_biome_layer(&mut self, requested: MapLayer) -> bool {
        let layer = match requested {
            MapLayer::Land => MapLayer::Surface,
            layer if layer.is_biome() => layer,
            _ => return false,
        };
        self.small_caves = false;
        self.biome_step = layer;
        self.layer = layer;
        true
    }
    pub(crate) fn reset_map_selection(&mut self) {
        self.dirty = true;
        self.inventory_layer = None;
        self.selected_biome = None;
        self.highlight = None;
        self.hover_biome = None;
        self.hover_highlight = None;
        self.pick = None;
    }
    /// A stored preference must never clip land in a game with no
    /// floating island, where the toggle is not even shown.
    pub(crate) fn floating_island_enabled(&self) -> bool {
        self.render_floating_island || !self.meta.capabilities().floating_island
    }
    /// Effective Terrain Textures: toggle plus mesh/mapping/palette.
    pub(crate) fn terrain_textures_effective(&self) -> bool {
        self.terrain_colours && self.terrain_textures_available
    }
    /// Effective Biome Map shading (grid raster only).
    pub(crate) fn biome_map_effective(&self) -> bool {
        self.biome_map && self.grids_available
    }
    /// Effective Depth Map shading (grid raster only; Mesh Depth
    /// has its own sidecar gate).
    pub(crate) fn depth_view_effective(&self) -> bool {
        self.depth_view && self.grids_available
    }
    pub(crate) fn clear_mesh_depth_cache(&mut self) {
        self.mesh_discovery_stamp = None;
        self.mesh_texture = None;
        self.mesh_pending = None;
        self.mesh_failed = None;
    }
    /// Discover or refresh the mesh-depth sidecar for the current
    /// map profile. Cheap stamp check every frame; signature
    /// validation only when the manifest or mesh index changes, so
    /// a regenerated sidecar is picked up without a restart.
    pub(crate) fn refresh_mesh_depth(&mut self) {
        if !self.mesh_depth_enabled {
            // Nothing shades behind hidden controls.
            self.mesh_texture = None;
            self.mesh_pending = None;
            self.mesh_failed = None;
            return;
        }
        let stamp = |path: std::path::PathBuf| {
            std::fs::metadata(path)
                .map(|meta| {
                    format!(
                        "{}:{:?}",
                        meta.len(),
                        meta.modified()
                            .ok()
                            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|duration| duration.as_nanos())
                            .unwrap_or_default()
                    )
                })
                .unwrap_or_else(|_| "missing".into())
        };
        let current = format!(
            "{}|{}|{}|{}x{}",
            self.map_data_root.display(),
            stamp(self.map_data_root.join("mesh-depth/manifest.json")),
            stamp(self.map_data_root.join("mesh3d/index.json")),
            self.meta.width,
            self.meta.height
        );
        if self.mesh_discovery_stamp.as_deref() != Some(current.as_str()) {
            let previous_key = self
                .mesh_sidecar
                .as_ref()
                .map(|sidecar| sidecar.cache_key());
            let (sidecar, status) = crate::mesh_depth::discover(&self.map_data_root, &self.meta);
            let next_key = sidecar.as_ref().map(|sidecar| sidecar.cache_key());
            if previous_key != next_key {
                self.mesh_texture = None;
                self.mesh_pending = None;
                self.mesh_failed = None;
            }
            self.mesh_sidecar = sidecar;
            self.mesh_status = status;
            self.mesh_discovery_stamp = Some(current);
        }
    }
    /// Whether mesh heights shade the depth map right now. Surface
    /// only; the sidecar contains the floating island top, so the
    /// island-off alternate surface stays on the height grid, and
    /// Terrain Textures keeps its own rendering.
    pub(crate) fn mesh_depth_effective(&self) -> bool {
        self.mesh_depth_enabled
            && self.mesh_depth_use
            && self.grids_available
            && self.mesh_available
            && self.mesh_sidecar.is_some()
            && self.layer == MapLayer::Surface
            && self.depth_view
            && self.floating_island_enabled()
            && !self.terrain_textures_effective()
    }
    pub(crate) fn mesh_depth_note(&self) -> String {
        if !self.mesh_depth_enabled {
            return "Mesh Depth Off".into();
        }
        if !self.grids_available {
            return "No Terrain Grid".into();
        }
        if !self.mesh_available {
            return "No Terrain Mesh".into();
        }
        if !self.mesh_status.is_available() {
            return self.mesh_status.note();
        }
        if self.layer != MapLayer::Surface {
            return "Surface Only".into();
        }
        if !self.floating_island_enabled() {
            return "Floating Island Off".into();
        }
        if self.terrain_textures_effective() {
            return "Terrain Textures On".into();
        }
        if !self.depth_view {
            return "Depth Map Off".into();
        }
        if !self.mesh_depth_use {
            return "Mesh Depth Off".into();
        }
        if self.mesh_pending.is_some() {
            return "Mesh Depth Updating…".into();
        }
        if self.mesh_failed.is_some() {
            return "Mesh Depth Failed".into();
        }
        self.mesh_status.note()
    }
    /// Mesh depth texture for the current shading, shaded in the
    /// background. Returns the previous mesh texture while a new
    /// one shades (same neutral/pigment variant only), otherwise
    /// `None` so the caller falls back to the height grid.
    pub(crate) fn mesh_depth_texture(
        &mut self,
        ctx: &egui::Context,
        neutral: bool,
    ) -> Option<egui::TextureId> {
        self.refresh_mesh_depth();
        if let Some((key, pending_neutral, side, receiver)) = self.mesh_pending.take() {
            match receiver.try_recv() {
                Ok(Ok(pixels)) if pixels.len() == side * side => {
                    self.mesh_texture = Some((
                        key,
                        pending_neutral,
                        ctx.load_texture(
                            "Mesh Depth",
                            egui::ColorImage::new([side, side], pixels),
                            egui::TextureOptions::LINEAR,
                        ),
                    ));
                    self.mesh_failed = None;
                }
                Ok(Ok(_)) => {
                    self.mesh_failed = Some((key, "shaded image size mismatch".into()));
                }
                Ok(Err(error)) => {
                    self.mesh_failed = Some((key, error));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.mesh_pending = Some((key, pending_neutral, side, receiver));
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.mesh_failed = Some((key, "background shading stopped".into()));
                }
            }
        }
        if !self.mesh_depth_effective() {
            return None;
        }
        let sidecar = self.mesh_sidecar.clone()?;
        let params = maps::depth_params();
        let neutral = neutral || params.neutral;
        // Desktop texture memory is the cap: 8192 RGBA is about
        // 256 MiB before the GPU copy, 12288 about 576 MiB. The
        // sidecar resolution still applies to web and export
        // sampling; here the output side is capped by the GPU.
        let side = sidecar
            .resolution()
            .min(ctx.input(|input| input.max_texture_side).max(1));
        let key = format!(
            "{}|{}|{neutral}|{side}",
            sidecar.cache_key(),
            params.cache_key()
        );
        if let Some((texture_key, texture_neutral, texture)) = &self.mesh_texture
            && *texture_key == key
            && *texture_neutral == neutral
        {
            return Some(texture.id());
        }
        let pending_same = self
            .mesh_pending
            .as_ref()
            .is_some_and(|(pending_key, _, _, _)| *pending_key == key);
        let failed_same = self
            .mesh_failed
            .as_ref()
            .is_some_and(|(failed_key, _)| *failed_key == key);
        if !pending_same && !failed_same {
            let meta = self.meta.clone();
            let worker_sidecar = sidecar.clone();
            let receiver = crate::worker::spawn(ctx.clone(), move || {
                crate::mesh_depth::shade_full_from_root(
                    &worker_sidecar,
                    &meta,
                    params,
                    neutral,
                    side,
                )
            });
            self.mesh_pending = Some((key.clone(), neutral, side, receiver));
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        // Keep showing the previous mesh shading while the new one
        // is prepared, but never the wrong neutral/pigment variant.
        self.mesh_texture
            .as_ref()
            .filter(|(_, texture_neutral, _)| *texture_neutral == neutral)
            .map(|(_, _, texture)| texture.id())
    }
    /// Locate the southwest landmass from imported terrain, rather than clipping
    /// the Mountain Island or the seafloor beneath the Floating Island.
    pub(crate) fn update_floating_island_depth(&mut self, ctx: &egui::Context) {
        if !self.grids_available {
            return;
        }
        if self.surface_has_island == self.floating_island_enabled() {
            return;
        }
        self.update_floating_island_bounds();
        if self.alternate_surface.is_none()
            && let Some(bounds) = self.floating_island_bounds
        {
            self.alternate_surface = Some(maps::without_floating_island(
                ctx,
                &self.meta,
                &self.maps[MapLayer::Surface.index()],
                &self.cave_intervals,
                bounds,
            ));
        }
        if let Some(alternate) = &mut self.alternate_surface {
            std::mem::swap(&mut self.maps[MapLayer::Surface.index()], alternate);
            self.surface_has_island = self.floating_island_enabled();
        }
    }

    pub(crate) fn update_floating_island_bounds(&mut self) {
        if self.floating_island_bounds.is_some() {
            return;
        }
        let step = self.meta.world_size / self.meta.width as f32;
        let mut bounds = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for (i, height) in self.maps[MapLayer::Land.index()].heights.iter().enumerate() {
            if !height.is_finite() || *height < 0.0 {
                continue;
            }
            let x = self.meta.origin[0] + (i % self.meta.width) as f32 * step;
            let z = self.meta.origin[2]
                + (i / self.meta.width) as f32 * self.meta.world_size / self.meta.height as f32;
            if x < 0.0 && z < 0.0 {
                bounds[0] = bounds[0].min(x - 32.0);
                bounds[1] = bounds[1].min(z - 32.0);
                bounds[2] = bounds[2].max(x + step + 32.0);
                bounds[3] = bounds[3].max(z + step + 32.0);
            }
        }
        self.floating_island_bounds = Some(bounds);
    }

    pub(crate) fn in_layer(
        &self,
        position: [f32; 3],
        layer: MapLayer,
        slot_tag: Option<&str>,
    ) -> bool {
        if !self.only_current_layer || !self.grids_available {
            return true;
        }
        if self.layer == MapLayer::HeightSlice {
            self.cave_intervals
                .contains(&self.meta, position, self.cave_height)
        } else if self.layer == MapLayer::SmallCaves {
            self.cave_intervals.contains_small(
                &self.meta,
                &self.batches,
                position,
                self.cave_step,
                slot_tag,
            )
        } else {
            self.layer == layer || self.layer == MapLayer::Surface && layer == MapLayer::Land
        }
    }
    // Recompute filtered visibility after selection, layer, or capability changes.
    pub(crate) fn refresh(&mut self) {
        if self.inventory_range != [self.min_y, self.max_y]
            || self.inventory_layer != Some(self.layer)
        {
            let objects: Vec<_> = self
                .objects
                .iter()
                .enumerate()
                .filter(|(i, _)| {
                    self.in_layer(self.objects[*i].position, self.object_layers[*i], None)
                })
                .map(|(_, p)| *p)
                .collect();
            let slots: Vec<_> = self
                .slots
                .iter()
                .enumerate()
                .filter(|(i, _)| {
                    self.in_layer(
                        self.slots[*i].position,
                        self.slot_layers[*i],
                        self.meta
                            .slot_biomes
                            .get(&self.slots[*i].biome.to_string())
                            .map(String::as_str),
                    )
                })
                .map(|(_, p)| *p)
                .collect();
            let map = &self.maps[self.layer.index()];
            self.biome_inventory = if self.grids_available {
                inventory_for_regions_matching(
                    &self.meta,
                    &map.regions,
                    &map.names,
                    &objects,
                    &slots,
                    [self.min_y, self.max_y],
                    |i| self.filters.matches(&self.meta.types[i]),
                )
            } else {
                Vec::new()
            };
            self.inventory_range = [self.min_y, self.max_y];
            self.inventory_layer = Some(self.layer);
        }
        let depth = |p: [f32; 3]| p[1] >= self.min_y && p[1] <= self.max_y;
        self.overlays.select_prefabs(
            self.selected
                .iter()
                .filter(|&&i| self.placed && self.filters.matches(&self.meta.types[i]))
                .map(|&i| self.meta.types[i].prefab.clone())
                .collect(),
        );
        self.visible_objects = self
            .objects
            .iter()
            .enumerate()
            .filter(|(i, p)| {
                self.in_layer(self.objects[*i].position, self.object_layers[*i], None)
                    && depth(p.position)
                    && (self.placed
                        && self.selected.contains(&p.entity)
                        && self.filters.matches(&self.meta.types[p.entity]))
            })
            .map(|(i, _)| i)
            .collect();
        let candidates: BTreeMap<u32, Vec<&Candidate>> = self
            .meta
            .candidates
            .iter()
            .filter_map(|(k, v)| {
                Some((
                    k.parse().ok()?,
                    v.iter()
                        .filter(|c| {
                            self.selected.contains(&c.entity)
                                && self.filters.matches(&self.meta.types[c.entity])
                        })
                        .collect(),
                ))
            })
            .collect();
        self.visible_slots = if self.spawn {
            self.slots
                .iter()
                .enumerate()
                .filter(|(i, s)| {
                    self.in_layer(
                        self.slots[*i].position,
                        self.slot_layers[*i],
                        self.meta
                            .slot_biomes
                            .get(&self.slots[*i].biome.to_string())
                            .map(String::as_str),
                    ) && depth(s.position)
                        && (self.all_slots
                            || candidates
                                .get(&s.biome)
                                .is_some_and(|v| v.iter().any(|c| eligible(c, s))))
                })
                .map(|(i, _)| i)
                .collect()
        } else {
            Vec::new()
        };
        self.marker_grid = 0.0;
        self.dirty = false;
    }
    // Quantized world-space cells keep dense marker clouds stable across small zoom changes.
    pub(crate) fn rebuild_markers(&mut self, scale: f32) {
        let cell_size = 2.0_f32.powf((5.0 / scale).log2().ceil()).max(0.25);
        if cell_size == self.marker_grid {
            return;
        }
        if !self.group_markers {
            self.draw_objects = self.visible_objects.clone();
            self.draw_slots = self.visible_slots.clone();
            self.marker_grid = cell_size;
            return;
        }
        self.draw_objects = stable_markers(
            &self.visible_objects,
            |i| self.objects[i].position,
            cell_size,
        );
        self.draw_slots =
            stable_markers(&self.visible_slots, |i| self.slots[i].position, cell_size);
        self.marker_grid = cell_size;
    }
    pub(crate) fn select_biome(&mut self, ctx: &egui::Context, region: Option<usize>) {
        let region = if self.grids_available { region } else { None };
        self.selected_biome = region;
        // In Biome Mesh mode the highlight is drawn from the cached
        // polygons, so no raster highlight texture is built. The
        // map draw rebuilds it if mesh mode is turned off later.
        let existing = self.highlight.take();
        self.highlight = if self.biome_mesh_effective() {
            None
        } else if self.biome_highlights {
            self.highlight_texture(ctx, region, 55, existing)
        } else {
            None
        };
    }

    /// Toggle only the hover and selected biome highlight visuals.
    /// Hover state, biome selection and biome information stay live,
    /// so turning highlights back on restores both immediately.
    pub(crate) fn set_biome_highlights(&mut self, ctx: &egui::Context, enabled: bool) {
        if self.biome_highlights == enabled {
            return;
        }
        self.biome_highlights = enabled;
        if enabled && self.biome_mesh_effective() {
            self.hover_highlight = None;
            self.highlight = None;
        } else if enabled {
            let existing_hover = self.hover_highlight.take();
            let hover_region = self
                .hover_biome
                .filter(|region| Some(*region) != self.selected_biome);
            self.hover_highlight = self.highlight_texture(ctx, hover_region, 22, existing_hover);
            let existing = self.highlight.take();
            self.highlight = self.highlight_texture(ctx, self.selected_biome, 55, existing);
        } else {
            self.hover_highlight = None;
            self.highlight = None;
        }
    }

    /// Imported detail tile footprints for the Import Tile Grid,
    /// loaded once on first use. None when this import has no
    /// usable tile index.
    pub(crate) fn import_tiles(&mut self) -> Option<&[crate::grids::ImportTile]> {
        if !self.mesh_available {
            return None;
        }
        if self.import_tiles.is_none() {
            let path = self.map_data_root.join("mesh3d/index.json");
            self.import_tiles = Some(
                std::fs::read(path)
                    .ok()
                    .and_then(|bytes| crate::grids::parse_import_tiles(&bytes)),
            );
        }
        self.import_tiles.as_ref().and_then(Option::as_deref)
    }

    pub(crate) fn height_slice_cells(&mut self) -> Option<&[crate::grids::DerivedGridCell]> {
        if !self.grids_available {
            return None;
        }
        if self.height_slice_cells.is_none() {
            self.height_slice_cells = Some(crate::grids::height_slice_cells(
                &self.meta,
                &self.map_biomes,
                &self.maps[MapLayer::Surface.index()].heights,
            ));
        }
        self.height_slice_cells.as_ref().and_then(Option::as_deref)
    }

    pub(crate) fn world_edge_cells(&mut self) -> Option<&[crate::grids::DerivedGridCell]> {
        if !self.grids_available {
            return None;
        }
        if self.world_edge_cells.is_none() {
            self.world_edge_cells =
                Some(crate::grids::world_edge_cells(&self.meta, &self.map_biomes));
        }
        self.world_edge_cells.as_ref().and_then(Option::as_deref)
    }

    pub(crate) fn spawn_density_cells(&mut self) -> &[crate::grids::DerivedGridCell] {
        if self.spawn_density_cells.is_none() {
            self.spawn_density_cells =
                Some(crate::grids::spawn_density_cells(&self.meta, &self.slots));
        }
        self.spawn_density_cells.as_deref().unwrap_or_default()
    }

    pub(crate) fn scanner_coverage_cells(
        &mut self,
        circles: &[([f32; 2], f32)],
    ) -> &[crate::grids::DerivedGridCell] {
        let stale = self
            .scanner_coverage_cache
            .as_ref()
            .is_none_or(|(cached, _)| cached.as_slice() != circles);
        if stale {
            self.scanner_coverage_cache = Some((
                circles.to_vec(),
                crate::grids::scanner_coverage_cells(&self.meta, circles),
            ));
        }
        self.scanner_coverage_cache
            .as_ref()
            .map(|(_, cells)| cells.as_slice())
            .unwrap_or_default()
    }

    fn biome_mesh_key(&self) -> BiomeMeshKey {
        (
            self.map_data_root.clone(),
            self.meta.width,
            self.meta.height,
        )
    }
    /// Whether reconstructed biome polygons drive the desktop
    /// surface map right now. Surface only for now: other layers,
    /// the web map, the 3D map and exports keep the biome raster.
    pub(crate) fn biome_mesh_effective(&self) -> bool {
        self.grids_available
            && self.biome_mesh_enabled
            && self.biome_mesh_use
            && self.layer == MapLayer::Surface
            && self.biome_mesh.is_some()
            && self.biome_mesh_key.as_ref() == Some(&self.biome_mesh_key())
    }
    pub(crate) fn clear_biome_mesh_cache(&mut self) {
        self.biome_mesh = None;
        self.biome_mesh_key = None;
        self.biome_mesh_pending = None;
        self.biome_mesh_failed = None;
    }
    /// Build the surface biome mesh in the background from the
    /// regions already loaded, so no reimport is needed and the
    /// raster keeps showing until the polygons are ready.
    pub(crate) fn refresh_biome_mesh(&mut self, ctx: &egui::Context) {
        if let Some((key, receiver)) = self.biome_mesh_pending.take() {
            match receiver.try_recv() {
                Ok(Some(mesh)) => {
                    if key == self.biome_mesh_key() {
                        self.biome_mesh = Some(mesh);
                        self.biome_mesh_key = Some(key);
                        self.biome_mesh_failed = None;
                    }
                }
                Ok(None) => {
                    self.biome_mesh_failed = Some(key);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.biome_mesh_pending = Some((key, receiver));
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.biome_mesh_failed = Some(key);
                }
            }
        }
        if !self.grids_available
            || !self.biome_mesh_enabled
            || !self.biome_mesh_use
            || self.layer != MapLayer::Surface
        {
            return;
        }
        let key = self.biome_mesh_key();
        if self.biome_mesh_key.as_ref() == Some(&key)
            || self
                .biome_mesh_pending
                .as_ref()
                .is_some_and(|(pending, _)| pending == &key)
            || self.biome_mesh_failed.as_ref() == Some(&key)
        {
            return;
        }
        let regions = self.maps[MapLayer::Surface.index()].regions.clone();
        let (width, height) = (self.meta.width, self.meta.height);
        let receiver = crate::worker::spawn(ctx.clone(), move || {
            crate::biome_mesh::BiomeMesh::build(&regions, width, height).map(std::sync::Arc::new)
        });
        self.biome_mesh_pending = Some((key, receiver));
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    pub(crate) fn biome_mesh_note(&self) -> String {
        if !self.grids_available {
            return "No Terrain Grid".into();
        }
        if !self.biome_mesh_enabled {
            return "Biome Mesh Off".into();
        }
        if !self.biome_mesh_use {
            return "Biome Mesh Off".into();
        }
        if self.layer != MapLayer::Surface {
            return "Surface Only".into();
        }
        if self.biome_mesh_pending.is_some() {
            return "Biome Mesh Building…".into();
        }
        if self.biome_mesh_failed.as_ref() == Some(&self.biome_mesh_key()) {
            return "Biome Mesh Failed".into();
        }
        match &self.biome_mesh {
            Some(mesh) if self.biome_mesh_effective() && mesh.degraded => {
                "Biome Mesh Incomplete".into()
            }
            Some(mesh) if self.biome_mesh_effective() => {
                format!("Biome Mesh – {} Polygons", mesh.faces.len())
            }
            _ => "Biome Mesh Building…".into(),
        }
    }
    /// Biome at a world position for hover and click. In Biome Mesh
    /// mode this is polygon membership in the drawn faces, so
    /// picking agrees with the fill where smoothing moved the
    /// boundary; otherwise it is the native raster lookup.
    pub(crate) fn biome_at(&self, world: [f32; 2]) -> Option<usize> {
        if !self.grids_available {
            return None;
        }
        if self.biome_mesh_effective()
            && let Some(mesh) = &self.biome_mesh
        {
            let raster = [
                (world[0] - self.meta.origin[0]) / self.meta.world_size * mesh.width as f32,
                (world[1] - self.meta.origin[2]) / self.meta.world_size * mesh.height as f32,
            ];
            return mesh.region_at(raster);
        }
        region_at(
            &self.meta,
            &self.maps[self.layer.index()].regions,
            world[0],
            world[1],
        )
    }
    /// Paint cached biome polygon triangles. With `only_region`
    /// set, only that region's faces are painted in `highlight`
    /// colour; otherwise every face is painted in its biome colour
    /// at `alpha`.
    pub(crate) fn paint_biome_mesh(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        screen: impl Fn(f32, f32) -> Pos2,
        alpha: u8,
        only_region: Option<usize>,
        highlight: Option<Color32>,
    ) {
        let Some(mesh) = &self.biome_mesh else {
            return;
        };
        let mut egui_mesh = egui::Mesh::default();
        for face in &mesh.faces {
            if only_region.is_some_and(|region| face.region as usize != region) {
                continue;
            }
            let min = maps::contour_world(&self.meta, [face.bounds[0], face.bounds[1]]);
            let max = maps::contour_world(&self.meta, [face.bounds[2], face.bounds[3]]);
            if !rect.intersects(Rect::from_two_pos(
                screen(min[0], min[1]),
                screen(max[0], max[1]),
            )) {
                continue;
            }
            let colour = match highlight {
                Some(colour) => colour,
                None => {
                    let base = color(face.region as usize);
                    Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha)
                }
            };
            let offset = egui_mesh.vertices.len() as u32;
            for point in &face.points {
                let world = maps::contour_world(&self.meta, *point);
                egui_mesh.colored_vertex(screen(world[0], world[1]), colour);
            }
            for triangle in &face.triangles {
                egui_mesh
                    .indices
                    .extend(triangle.iter().map(|index| index + offset));
            }
        }
        if !egui_mesh.indices.is_empty() {
            painter.add(egui::Shape::mesh(egui_mesh));
        }
    }
    /// Exact biome border segments: raster cell edges matching
    /// the Biome Map, with no smoothing. The 3D map and exports
    /// use these raster contours even in Biome Mesh mode; only
    /// the desktop 2D map draws mesh borders.
    pub(crate) fn biome_border_segments(&self) -> &[[[f32; 2]; 2]] {
        if self.grids_available {
            &self.maps[self.layer.index()].borders
        } else {
            &[]
        }
    }
    /// Exact crater/world outline segments.
    pub(crate) fn crater_segments(&self) -> &[[[f32; 2]; 2]] {
        if self.grids_available {
            &self.crater_lines
        } else {
            &[]
        }
    }
    /// Opaque map-background outside the world edge, transparent
    /// inside: drawn over the terrain raster/textures for Trim Map
    /// Edge, under borders and markers.
    pub(crate) fn trim_mask_texture(&mut self, ctx: &egui::Context) -> egui::TextureId {
        let background = crate::ui_polish::TEXT_EDIT_FILL();
        if self
            .trim_texture
            .as_ref()
            .is_none_or(|(color, _)| *color != background)
        {
            let inside = maps::trim_inside(&self.meta, &self.map_biomes);
            let mut pixels = Vec::with_capacity(self.meta.width * self.meta.height);
            for y in (0..self.meta.height).rev() {
                for x in 0..self.meta.width {
                    pixels.push(
                        if inside.get(y * self.meta.width + x).copied().unwrap_or(true) {
                            Color32::TRANSPARENT
                        } else {
                            background
                        },
                    );
                }
            }
            self.trim_texture = Some((
                background,
                ctx.load_texture(
                    "Trim Map Edge",
                    egui::ColorImage::new([self.meta.width, self.meta.height], pixels),
                    egui::TextureOptions::NEAREST,
                ),
            ));
        }
        self.trim_texture.as_ref().unwrap().1.id()
    }
    pub(crate) fn highlight_texture(
        &self,
        ctx: &egui::Context,
        region: Option<usize>,
        alpha: u8,
        existing: Option<egui::TextureHandle>,
    ) -> Option<egui::TextureHandle> {
        region.map(|selected| {
            let map = &self.maps[self.layer.index()];
            let pixels = (0..self.meta.height)
                .rev()
                .flat_map(|y| {
                    (0..self.meta.width).map(move |x| {
                        if map.regions[y * self.meta.width + x] as usize == selected {
                            Color32::from_rgba_unmultiplied(248, 226, 160, alpha)
                        } else {
                            Color32::TRANSPARENT
                        }
                    })
                })
                .collect();
            // Reuse the previous full-map texture in place: hover
            // crossing biome boundaries otherwise allocates and
            // frees a whole-map GPU texture per boundary.
            let image = egui::ColorImage::new([self.meta.width, self.meta.height], pixels);
            match existing {
                Some(mut handle) => {
                    handle.set(image, egui::TextureOptions::LINEAR);
                    handle
                }
                None => ctx.load_texture(
                    format!("Biome highlight {alpha}"),
                    image,
                    egui::TextureOptions::LINEAR,
                ),
            }
        })
    }
    pub(crate) fn filtered_row(
        &self,
        name: &str,
        ids: &[usize],
        placed: usize,
        slots: usize,
    ) -> ObjectRow {
        let matching: Vec<_> = ids
            .iter()
            .copied()
            .filter(|i| self.filters.matches(&self.meta.types[*i]))
            .collect();
        let (placed, slots) = if matching.len() == ids.len() {
            (placed, slots)
        } else {
            let placed = matching.iter().map(|i| self.object_counts[*i]).sum();
            let slots = self
                .global_slot_counts
                .iter()
                .filter(|((biome, mask), _)| {
                    self.meta
                        .candidates
                        .get(&biome.to_string())
                        .is_some_and(|cs| {
                            cs.iter().any(|c| {
                                c.count > 0
                                    && matching.contains(&c.entity)
                                    && c.slot < 32
                                    && mask & (1u32 << c.slot) != 0
                            })
                        })
                })
                .map(|(_, count)| count)
                .sum();
            (placed, slots)
        };
        ObjectRow {
            name: name.into(),
            ids: matching,
            placed,
            slots,
        }
    }
    pub(crate) fn list_row(&mut self, ui: &mut egui::Ui, row: &ObjectRow) {
        let mut enabled = row.ids.iter().all(|i| self.selected.contains(i));
        let (changed, clicked) = right_check(
            ui,
            &format!(
                "{} ({}/{})",
                self.names
                    .row(&row.name, row.ids.iter().map(|i| &self.meta.types[*i])),
                row.placed,
                row.slots
            ),
            &mut enabled,
            crate::ui_polish::MUTED(),
            self.inspect_entity.is_some_and(|i| row.ids.contains(&i)),
            "Counts are placed objects / possible spawn slots, not expected amounts. Click name to inspect; checkbox shows or hides on the map",
        );
        if clicked || changed {
            self.inspect_entity = row.ids.first().copied();
        }
        if changed {
            for i in &row.ids {
                if enabled {
                    self.selected.insert(*i);
                } else {
                    self.selected.remove(i);
                }
            }
            self.dirty = true;
        }
    }
    pub(crate) fn category_rows(
        &mut self,
        ui: &mut egui::Ui,
        category: Kind,
        rows: &[ObjectRow],
        ids: &BTreeSet<usize>,
        scope: &str,
        open: bool,
    ) {
        let mut selected = ids.iter().all(|i| self.selected.contains(i));
        let searching =
            scope == "objects" && !crate::ui_polish::normalised_query(&self.search).is_empty();
        let mut open_override = None;
        if scope == "objects" {
            // Search force-opens matching categories and restores the
            // pre-search state when cleared; Expand/Collapse all sets
            // every category for one frame, but is disabled while
            // searching so it cannot fight the restore.
            let key = category.label().to_owned();
            if searching {
                let was_open = crate::ui_polish::collapsing_is_open(ui, (scope, category), open);
                self.object_category_saved_open
                    .entry(key)
                    .or_insert(was_open);
                open_override = Some(true);
            } else if let Some(expand) = self.object_categories_expand {
                open_override = Some(expand);
                self.object_category_saved_open.remove(&key);
            } else if let Some(previous) = self.object_category_saved_open.remove(&key) {
                open_override = Some(previous);
            }
        }
        let mut header = crate::ui_polish::CollapsingCustomHeader::with_open(
            ui,
            (scope, category),
            open,
            open_override,
            // While searching the category is forced open; a header
            // click must not toggle the state that will be restored.
            !searching,
        );
        header.show_header(ui, |ui| {
            let result = right_check(
                ui,
                category.label(),
                &mut selected,
                kind_color(category),
                false,
                "Click name to expand or collapse; checkbox shows or hides the whole category",
            );
            if result.0 {
                for i in ids {
                    if selected {
                        self.selected.insert(*i);
                    } else {
                        self.selected.remove(i);
                    }
                }
                self.dirty = true;
            }
            result.1
        });
        header.body(ui, |ui| {
            for row in rows {
                self.list_row(ui, row);
            }
        });
    }
    pub(crate) fn filter_panel(&mut self, ui: &mut egui::Ui) {
        crate::ui_polish::resizable_section_state(
            ui,
            "map-type-filters",
            "Object Filters",
            crate::ui_polish::SECTION_HEIGHT_MD,
            crate::ui_polish::SECTION_MIN_HEIGHT,
            false,
            None,
            |ui| {
                if ui.button("Clear Filters").clicked() {
                    self.filters.selected.clear();
                    self.dirty = true;
                    self.inventory_layer = None;
                }
                {
                    for (key, label) in filters::TypeFilters::options() {
                        let mut checked = self.filters.selected.contains(key);
                        let help = match key {
                            "Item" => {
                                "The object has a pickup component, though scripts may currently prevent pickup. Objects whose capability was not extracted are omitted."
                            }
                            "Pickupable" => {
                                "The object starts out pickupable. Objects whose capability was not extracted are omitted."
                            }
                            "Scannable" => {
                                "Has a matching entry in the game's scanner table. Objects with no known type are omitted."
                            }
                            "Interactive" => {
                                "The object can be interacted with by hand. Objects whose capability was not extracted are omitted."
                            }
                            "SceneryTechnical" => {
                                "Scenery and technical objects, from the game's prefab paths and extracted components."
                            }
                            _ => "Match this type in the object browser and biome inventory.",
                        };
                        if ui
                            .checkbox(&mut checked, label)
                            .hover_text_once(help)
                            .changed()
                        {
                            if checked {
                                self.filters.selected.insert(key.into());
                            } else {
                                self.filters.selected.remove(key);
                            }
                            self.dirty = true;
                            self.inventory_layer = None;
                        }
                    }
                }
            },
        );
    }
    pub(crate) fn biome_panel(&mut self, ui: &mut egui::Ui) {
        if !self.grids_available {
            ui.weak("No Terrain Grid");
            return;
        }
        let Some(b) = self.selected_biome else {
            ui.weak("Select a biome.");
            return;
        };
        ui.colored_label(
            color(b),
            identifiers::preferred_label(
                &self.maps[self.layer.index()].names[b],
                Some(&self.maps[self.layer.index()].names[b]),
                Some(b as u64),
            ),
        );
        let mut categories: Vec<_> = self.biome_inventory[b]
            .iter()
            .map(|(kind, entries)| {
                (
                    *kind,
                    entries
                        .iter()
                        .filter(|(_, row)| {
                            row.entities
                                .iter()
                                .any(|i| self.filters.matches(&self.meta.types[*i]))
                        })
                        .map(|(name, row)| ObjectRow {
                            name: name.clone(),
                            ids: row
                                .entities
                                .iter()
                                .copied()
                                .filter(|i| self.filters.matches(&self.meta.types[*i]))
                                .collect(),
                            placed: row.placements,
                            slots: row.slots,
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        categories.sort_by_key(|(kind, _)| Kind::ALL.iter().position(|k| k == kind));
        // No nested capped scroll: the Biome section auto-fits the
        // whole inventory and the inspector sidebar scrolls. Rows
        // were already all laid out inside the old capped area.
        for (kind, rows) in categories {
            if rows.is_empty() {
                continue;
            }
            let ids = rows.iter().flat_map(|r| r.ids.iter().copied()).collect();
            self.category_rows(ui, kind, &rows, &ids, "biome", kind != Kind::Other);
        }
    }
    pub(crate) fn site_name(&self, site: &overlays::Site) -> String {
        if (identifiers::prefer_ids() || self.names.show_techtype || self.names.show_techtype_id)
            && let Some(entity) = self.meta.types.iter().find(|e| e.prefab == site.prefab)
        {
            self.names.label(entity)
        } else if identifiers::prefer_ids() {
            let prefab = site
                .prefab
                .rsplit('/')
                .next()
                .unwrap_or(&site.prefab)
                .trim_end_matches(".prefab");
            identifiers::preferred_label(&site.name, Some(prefab), None)
        } else {
            site.name.clone()
        }
    }
    pub(crate) fn tech_panel(&mut self, ui: &mut egui::Ui) {
        // Player-placed markers have no technical details.
        if matches!(self.pick, Some(Pick::Pin(_))) {
            return;
        }
        crate::ui_polish::collapsing_header(ui, "Technical Details").id_salt("map-pick-technical-details").id_salt("map-save-object-technical-details").id_salt("map-site-technical-details")
            .id_salt("map-technical-details")
            .default_open(false)
            .show(ui, |ui| {
                if self.inspect_entity.is_none()
                    && let Some(Pick::Site(i)) = self.pick
                {
                    let site = &self.overlays.sites[i];
                    ui.strong(self.site_name(site));
                    for (key, value) in &site.properties {
                        ui.label(format!("{}: {value}", key.replace(" \u{00b7} ", ", ")));
                    }
                    if self.names.show_paths {crate::ui_polish::collapsing_header(ui, "Object Identifiers").id_salt("map-entity-identifiers").id_salt("map-site-identifiers").show(ui, |ui| {
                        ui.label(egui::RichText::new(&site.prefab).small().weak());
                    });}
                    return;
                }
                let inspected = match self.pick {
                    Some(Pick::SaveObject(i)) => self.save_entity_indices.get(i).copied().flatten(),
                    Some(
                        Pick::SaveSlot(_)
                        | Pick::SaveStructure(_)
                        | Pick::SaveSignal(_)
                        | Pick::BasePiece { .. },
                    ) => None,
                    _ => self.inspect_entity,
                };
                let Some(i) = inspected else {
                    ui.weak("Select an object.");
                    return;
                };
                let variants: Vec<_> = self
                    .groups
                    .iter()
                    .find(|(_, _, ids, _, _)| ids.contains(&i))
                    .map(|(_, _, ids, _, _)| ids.clone())
                    .unwrap_or_else(|| vec![i]);
                let mut chosen = i;
                if variants.len() > 1 {
                    crate::ui_polish::combo_box(ui, "prefab_variant", "Object Variant", |ui| {
                            for (number,id) in variants.iter().enumerate() {
                                ui.selectable_value(
                                    &mut chosen,
                                    *id,
                                    if identifiers::prefer_ids() {self.names.label(&self.meta.types[*id])} else if self.names.show_prefab {self.meta.types[*id].prefab.rsplit('/').next().unwrap_or(&self.meta.types[*id].prefab).to_owned()} else {format!("Variant {}",number+1)},
                                );
                            }
                        });
                    self.inspect_entity = Some(chosen);
                }
                let e = &self.meta.types[chosen];
                ui.strong(self.names.label(e));
                ui.label(format!("Pickupable: {}", self.filters.pickupable(e))).hover_text_once("The game's default for this object. Scripts, containment and inventory room can change whether pickup succeeds.");
                let tech = self.names.tech_name(e).unwrap_or(&e.tech);
                if !tech.is_empty() && (self.names.show_techtype || self.names.show_techtype_id) { ui.label(format!("Internal Name: {}", self.names.label(e))); }
                let mut properties = BTreeMap::new();
                for key in [
                    self.tech_info["by_tech"].get(tech),
                    self.tech_info["by_entity"].get(&e.id),
                ]
                .into_iter()
                .flatten()
                {
                    if let Some(values) = key.as_object() {
                        for (key, value) in values {
                            let display=identifiers::DisplayOptions {tech_name:self.names.show_techtype,tech_id:self.names.show_techtype_id,prefab_info:self.names.show_prefab,file_paths:self.names.show_paths,prefer_ids:identifiers::prefer_ids()};
                            if !display.allows_field(key,value.as_str().unwrap_or("")) {continue;}
                            if value.as_str().is_none_or(|value|!value.trim().is_empty()) { properties.insert(key, value); }
                        }
                    }
                }
                if properties.is_empty() {
                    crate::ui_polish::empty_state(ui, "No additional properties.");
                }
                crate::ui_polish::stat_grid_capped(
                    ui,
                    "tech_properties",
                    ui.available_width() * 0.47,
                    |ui| {
                        for (key, value) in properties {
                            // Property keys are imported data and
                            // separate their parts with middle dots;
                            // match on those, display with commas.
                            let label = if key.contains("WaterParkCreatureData · ") {
                                key.split(" · ").last().unwrap_or(key).to_string()
                            } else {
                                key.replace("FleeOnDamage · ", "Escape, ").replace(
                                    "DropTool · Bleeder damage",
                                    "Damage to attached bleeders",
                                )
                            };
                            ui.label(label.replace(" · ", ", "))
                                .hover_text_once(key.replace(" · ", ", "));
                            if let Some(text) = value.as_str() {
                                ui.label(text);
                            } else {
                                ui.label(value.to_string());
                            }
                            ui.end_row();
                        }
                    });
                if let Some(site) = self.overlays.sites.iter().find(|site| site.prefab == e.prefab) {
                    for (key, value) in &site.properties { ui.label(format!("{}: {value}", key.replace(" \u{00b7} ", ", "))); }
                }
                if self.names.show_prefab || self.names.show_paths {crate::ui_polish::collapsing_header(ui, "Object Identifiers").show(ui, |ui| {
                    if self.names.show_paths {ui.label(egui::RichText::new(&e.prefab).small().weak());}
                    if self.names.show_prefab {ui.label(egui::RichText::new(&e.id).small().weak());}
                });}
            });
    }

    // Dispatch by the picked source so inventories and properties stay with their actual owner.
    pub(crate) fn details(&mut self, ui: &mut egui::Ui) {
        if let Some(Pick::Pin(i)) = self.pick {
            let Some(pin) = self.pins.get_mut(i) else {
                self.pick = None;
                ui.label("Select a marker to inspect it.");
                return;
            };
            crate::ui_polish::heading(ui, pin.name.clone());
            crate::ui_polish::badge(ui, "Marker", crate::ui_polish::MUTED());
            ui.text_edit_singleline(&mut pin.name);
            ui.horizontal(|ui| {
                ui.label("Colour");
                ui.color_edit_button_srgb(&mut pin.color);
            });
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut pin.position[0]).prefix("X "));
                if let Some(y) = pin.height.as_mut() {
                    ui.add(egui::DragValue::new(y).prefix("Y "));
                }
                ui.add(egui::DragValue::new(&mut pin.position[1]).prefix("Z "));
            });
            let pos = [pin.position[0], pin.height.unwrap_or(0.0), pin.position[1]];
            let mut remove = false;
            crate::ui_polish::button_group(ui, |ui| {
                if ui
                    .button("Copy Coordinates")
                    .hover_text_once("Copy these coordinates")
                    .clicked()
                {
                    ui.ctx()
                        .copy_text(format!("{:.1} {:.1} {:.1}", pos[0], pos[1], pos[2]));
                }
                if ui
                    .add(crate::ui_polish::danger_small_button("Remove"))
                    .clicked()
                {
                    remove = true;
                }
            });
            if remove {
                self.remove_pin(i);
            }
            return;
        }
        if let Some(Pick::Site(i)) = self.pick {
            let site = &self.overlays.sites[i];
            crate::ui_polish::heading(ui, self.site_name(site));
            let [x, y, z] = site.position_xyz;
            crate::ui_polish::coordinates(ui, [x, y, z]);
            let key = site.visit_key();
            let mut seen = self.visited.contains(&key);
            if ui.checkbox(&mut seen, "Visited and Collected").changed() {
                if seen {
                    self.visited.insert(key);
                } else {
                    self.visited.remove(&key);
                }
            }
            if ui
                .button("Copy Coordinates")
                .hover_text_once("Copy these coordinates")
                .clicked()
            {
                ui.ctx().copy_text(format!("{x:.1} {y:.1} {z:.1}"));
            }
            if self.names.show_paths {
                crate::ui_polish::collapsing_header(ui, "Technical Details").show(ui, |ui| {
                    ui.label(egui::RichText::new(&site.source).small().weak());
                    ui.label(egui::RichText::new(&site.prefab).small().weak());
                });
            }
            return;
        }

        if let Some(Pick::SaveStructure(i) | Pick::BasePiece { structure: i, .. }) = self.pick {
            let Some(structure) = self.save_map.structures.get(i) else {
                self.pick = None;
                ui.label("Select a marker to inspect it.");
                return;
            };
            crate::ui_polish::heading(ui, &structure.label);
            crate::ui_polish::badge(
                ui,
                match structure.kind.as_str() {
                    "Base" => "Base",
                    "Seamoth" => "Seamoth",
                    "PrawnSuit" => "Prawn Suit",
                    "Cyclops" => "Cyclops",
                    "Lifepod" => "Lifepod",
                    "Constructable" => "Constructable",
                    _ => "Saved Structure",
                },
                crate::ui_polish::MUTED(),
            );
            crate::ui_polish::coordinates(ui, structure.position);
            ui.label(format!(
                "Pieces: {}, Interior: {}",
                structure.piece_count, structure.interior_count
            ));
            if structure.unsupported_count > 0 {
                crate::ui_polish::badge(
                    ui,
                    &format!("Unsupported: {}", structure.unsupported_count),
                    crate::ui_polish::GOLD(),
                );
            }
            if structure.missing_footprint {
                crate::ui_polish::badge(
                    ui,
                    if structure.is_base() || structure.kind == "Constructable" {
                        "Reimport Builder Catalogue"
                    } else {
                        "Reimport Map Objects"
                    },
                    crate::ui_polish::GOLD(),
                );
            }
            let mut decks: Vec<&str> = Vec::new();
            for entry in &structure.entries {
                if let Some(deck) = entry.deck.as_deref()
                    && !decks.contains(&deck)
                {
                    decks.push(deck);
                }
            }
            if !decks.is_empty() {
                ui.strong("Decks");
                for deck in decks {
                    ui.label(deck);
                }
            }
            if !structure.warnings.is_empty() {
                crate::ui_polish::collapsing_header(
                    ui,
                    &format!("Warnings ({})", structure.warnings.len()),
                )
                .show(ui, |ui| {
                    for warning in &structure.warnings {
                        ui.colored_label(crate::ui_polish::GOLD(), warning);
                    }
                });
            }
            if !structure.modules.is_empty() {
                ui.strong("Modules");
                for module in &structure.modules {
                    ui.label(&module.name);
                }
            }
            if !structure.inventory.is_empty() {
                ui.strong("Inventory");
                inventory_rows(
                    ui,
                    &structure
                        .inventory
                        .iter()
                        .map(|item| serde_json::Value::String(item.clone()))
                        .collect::<Vec<_>>(),
                );
            }
            if ui.button("Copy Coordinates").clicked() {
                let [x, y, z] = structure.position;
                ui.ctx().copy_text(format!("{x:.1} {y:.1} {z:.1}"));
            }
            return;
        }
        if let Some(Pick::SaveSignal(i)) = self.pick {
            let Some(signal) = self.save_map.signals.get(i) else {
                self.pick = None;
                ui.label("Select a marker to inspect it.");
                return;
            };
            crate::ui_polish::heading(ui, &signal.label);
            crate::ui_polish::badge(ui, "PDA Signal", crate::ui_polish::MUTED());
            if !signal.visible {
                crate::ui_polish::badge(ui, "Hidden in PDA", crate::ui_polish::GOLD());
            }
            // displayPingInManager=false only removes the PDA
            // manager-tab row; the ping itself still draws, so
            // this is a badge, not a visibility gate.
            if !signal.display_in_manager {
                crate::ui_polish::badge(ui, "Not in PDA Manager", crate::ui_polish::MUTED());
            }
            crate::ui_polish::coordinates(ui, signal.position);
            if ui.button("Copy Coordinates").clicked() {
                let [x, y, z] = signal.position;
                ui.ctx().copy_text(format!("{x:.1} {y:.1} {z:.1}"));
            }
            return;
        }
        if let Some(Pick::SaveObject(i)) = self.pick
            && let Some(save) = &self.save
            && let Some(object) = save["map_objects"].as_array().and_then(|v| v.get(i))
        {
            let entity = self
                .save_entity_indices
                .get(i)
                .copied()
                .flatten()
                .map(|index| &self.meta.types[index]);
            let raw_name = object["name"].as_str().unwrap_or_default();
            let title = entity
                .map(|entity| self.names.label(entity))
                .unwrap_or_else(|| {
                    if raw_name.is_empty()
                        || raw_name == object["class_id"].as_str().unwrap_or_default()
                    {
                        "Unidentified Saved Object".to_owned()
                    } else {
                        raw_name.to_owned()
                    }
                });
            crate::ui_polish::heading(ui, &title);
            if object["active"].as_bool() == Some(false) {
                crate::ui_polish::badge(ui, "Inactive", crate::ui_polish::GOLD());
            }
            if object["category"].as_str() != Some("Loaded Slots")
                && !object["category"]
                    .as_str()
                    .unwrap_or_default()
                    .eq_ignore_ascii_case(&title)
            {
                ui.label(object["category"].as_str().unwrap_or("Saved Object"));
            }
            let p = &object["position"];
            crate::ui_polish::coordinates(
                ui,
                [
                    p[0].as_f64().unwrap_or_default() as f32,
                    p[1].as_f64().unwrap_or_default() as f32,
                    p[2].as_f64().unwrap_or_default() as f32,
                ],
            );
            if object["category"].as_str() == Some("Player") {
                if let Some(condition) = save["condition"].as_object() {
                    ui.strong("Condition");
                    for (name, value) in condition {
                        if let Some(value) = value.as_f64() {
                            ui.label(format!("{name}: {value:.1}"));
                        }
                    }
                }
                // Equipped items by their saved slot name
                // (Head, Tank, Chip1, ...), not a flat list.
                let equipment = save["equipment"].as_array();
                if let Some(equipment) = equipment.filter(|items| !items.is_empty()) {
                    ui.strong("Equipment");
                    for item in equipment {
                        ui.label(format!(
                            "{} – {}",
                            item["slot"].as_str().unwrap_or("Slot"),
                            item["name"].as_str().unwrap_or("Unknown item")
                        ));
                    }
                }
                for (key, title) in [
                    ("Player", "Player Inventory"),
                    ("Equipment", "Equipment"),
                    ("Pending", "Pending Items"),
                ] {
                    if key == "Equipment" && equipment.is_some_and(|items| !items.is_empty()) {
                        continue;
                    }
                    if let Some(items) = save["inventories"][key].as_array() {
                        ui.strong(title);
                        inventory_rows(ui, items);
                    }
                }
            } else if object["inventory"]
                .as_array()
                .is_some_and(|items| !items.is_empty())
                || object["category"].as_str() == Some("Storage")
                || object["object_kind"].as_str() == Some("Storage")
            {
                let empty: Vec<serde_json::Value> = Vec::new();
                let items = object["inventory"].as_array().unwrap_or(&empty);
                ui.strong("Inventory");
                if matches!(
                    object["inventory_status"].as_str(),
                    Some("unknown" | "partial")
                ) {
                    ui.label("Contents not fully available in this save.");
                }
                if !items.is_empty() || object["inventory_status"].as_str() != Some("unknown") {
                    inventory_rows(ui, items);
                }
            }
            if self.names.show_prefab {
                crate::ui_polish::collapsing_header(ui, "Technical Details").show(ui, |ui| {
                    if let Some(id) = object["id"].as_str() {
                        ui.label(format!("Object ID: {id}"));
                    }
                    if let Some(id) = object["class_id"].as_str() {
                        ui.label(format!("Prefab ID: {id}"));
                    }
                });
            }
            return;
        }
        if let Some(Pick::SaveSlot(i)) = self.pick
            && let Some(slot) = self
                .save
                .as_ref()
                .and_then(|v| v["slots"].as_array())
                .and_then(|v| v.get(i))
        {
            crate::ui_polish::heading(ui, "Loaded Spawn Slot");
            let biome = slot["biome"].as_u64();
            ui.label(
                match biome.and_then(|biome| self.meta.slot_biomes.get(&biome.to_string())) {
                    Some(name) => identifiers::preferred_label(
                        name,
                        biome.map(|biome| biome.to_string()).as_deref(),
                        None,
                    ),
                    None if identifiers::prefer_ids() => {
                        biome.map_or_else(|| "Unknown Biome".into(), |biome| biome.to_string())
                    }
                    None => "Unknown Biome".into(),
                },
            );
            let allowed: Vec<&str> = slot["allowed_types"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|value| value.as_str())
                .collect();
            ui.label(format!(
                "Allowed Types: {}",
                if allowed.is_empty() {
                    "Unknown".to_owned()
                } else {
                    allowed.join(", ")
                }
            ));
            if let Some(density) = slot["density"].as_f64() {
                ui.label(format!("Density {density:.3}"));
            }
            crate::ui_polish::coordinates(ui, saved_position(slot));
            return;
        }
        let Some(pick) = self.pick else {
            ui.label("Select a marker to inspect it.");
            return;
        };
        let (pos, source, key) = match pick {
            Pick::Pin(_)
            | Pick::Site(_)
            | Pick::SaveObject(_)
            | Pick::SaveSlot(_)
            | Pick::SaveStructure(_)
            | Pick::SaveSignal(_)
            | Pick::BasePiece { .. } => {
                unreachable!("Saved marker details handled above")
            }
            Pick::Object(i) => {
                let p = self.objects[i];
                crate::ui_polish::heading(ui, self.names.label(&self.meta.types[p.entity]));
                crate::ui_polish::badge(ui, "Placed Object", crate::ui_polish::MUTED());
                if self.names.show_paths {
                    ui.label(
                        egui::RichText::new(&self.meta.types[p.entity].prefab)
                            .small()
                            .weak(),
                    );
                }
                (p.position, p.source, atlas_core::assets::object_key(i))
            }
            Pick::Slot(i) => {
                let s = self.slots[i];
                crate::ui_polish::heading(ui, "Possible Spawn Slot");
                ui.label(match self.meta.slot_biomes.get(&s.biome.to_string()) {
                    Some(name) => {
                        identifiers::preferred_label(name, Some(&s.biome.to_string()), None)
                    }
                    None if identifiers::prefer_ids() => s.biome.to_string(),
                    None => "Unknown Biome".into(),
                });
                ui.label(format!(
                    "Allowed Types: {}, Density {:.3}",
                    ["Small", "Medium", "Large", "Tall", "Creature"]
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| s.mask & (1 << i) != 0)
                        .map(|(_, n)| *n)
                        .collect::<Vec<_>>()
                        .join(", "),
                    s.density
                ));
                (s.position, s.source, atlas_core::assets::slot_key(i))
            }
        };
        crate::ui_polish::coordinates(ui, pos);
        let mut seen = self.visited.contains(&key);
        if ui.checkbox(&mut seen, "Visited and Collected").changed() {
            if seen {
                self.visited.insert(key);
            } else {
                self.visited.remove(&key);
            }
        }
        if ui
            .button("Copy Coordinates")
            .hover_text_once("Copy these coordinates")
            .clicked()
        {
            ui.ctx()
                .copy_text(format!("{:.1} {:.1} {:.1}", pos[0], pos[1], pos[2]));
        }
        if self.names.show_paths {
            crate::ui_polish::collapsing_header(ui, "Technical Details").show(ui, |ui| {
                ui.label(
                    egui::RichText::new(format!("Build18/{}", self.meta.sources[source]))
                        .small()
                        .weak(),
                );
            });
        }
        if let Pick::Slot(i) = pick {
            let s = self.slots[i];
            ui.separator();
            ui.label(
                RichText::new("Possible Contents")
                    .strong()
                    .color(crate::ui_polish::GOLD()),
            );
            crate::ui_polish::badge(ui, "Unrestricted, Fresh-World", crate::ui_polish::MUTED());
            if let Some(candidates) = self.meta.candidates.get(&s.biome.to_string()) {
                // Real spawn chance and expected amount from the
                // shared probability model, not relative weight.
                let probabilities = atlas_core::spawn_probabilities(candidates, &s);
                let total: f64 = probabilities.iter().map(|(_, p)| *p).sum();
                for (c, probability) in probabilities.into_iter().filter(|(c, _)| c.count > 0) {
                    if ui
                        .selectable_label(
                            self.inspect_entity == Some(c.entity),
                            format!(
                                "{}, Spawn Chance {:.1}%, Expected {:.2}",
                                crate::format::quantity(
                                    &self.names.label(&self.meta.types[c.entity]),
                                    c.count
                                ),
                                probability * 100.,
                                probability * c.count as f64
                            ),
                        )
                        .clicked()
                    {
                        self.inspect_entity = Some(c.entity);
                    }
                }
                if total < 0.999 {
                    ui.weak(format!("Empty, Spawn Chance {:.1}%", (1. - total) * 100.));
                }
            }
        }
    }
}
impl eframe::App for Atlas {
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Some(path) = state_path() {
            persistence::save(&path.with_file_name("markers.json"), &self.pins);
            persistence::save(&path, &self.visited);
        }
    }
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.interface(ctx);
    }
}

/// Category gate for one floor-plan structure kind. Unknown
/// kinds stay visible: hiding an unrecognised structure would
/// silently drop it from the map.
pub(crate) fn structure_kind_enabled(
    kind: &str,
    vehicles: bool,
    lifepod: bool,
    base_parts: bool,
) -> bool {
    match kind {
        "Seamoth" | "PrawnSuit" | "Cyclops" => vehicles,
        "Lifepod" => lifepod,
        "Constructable" => base_parts,
        _ => true,
    }
}

#[cfg(test)]
mod search_index_tests {
    use super::{
        InspectHistory, MapLayer, NavState, Pick, click_target, group_haystack, kind_color,
        parallel_map, pick_after_pin_removal, resolve_biome_layer, structure_kind_enabled,
    };
    #[test]
    fn biome_layers_resolve_to_themselves() {
        // Regression: companion show-on-map set biome_step = layer - 1,
        // and the GUI re-derives layer = biome_step, landing one layer
        // too shallow (Lost River shown as Jellyshroom).
        for layer in MapLayer::BIOME {
            assert_eq!(resolve_biome_layer(layer.index()), Some(layer));
        }
        // Land is part of the surface layer; slice/caves are not biome
        // layers and out-of-range values must never reach maps[layer.index()].
        assert_eq!(resolve_biome_layer(0), Some(MapLayer::Surface));
        for layer in [6, 7, 99, usize::MAX] {
            assert_eq!(resolve_biome_layer(layer), None);
        }
    }
    #[test]
    fn marker_selection_follows_removal() {
        assert_eq!(pick_after_pin_removal(Some(Pick::Pin(1)), 1), None);
        assert_eq!(
            pick_after_pin_removal(Some(Pick::Pin(2)), 0),
            Some(Pick::Pin(1))
        );
        assert_eq!(
            pick_after_pin_removal(Some(Pick::Pin(0)), 2),
            Some(Pick::Pin(0))
        );
        assert_eq!(
            pick_after_pin_removal(Some(Pick::Object(3)), 0),
            Some(Pick::Object(3))
        );
    }
    #[test]
    fn first_click_selects_structure_then_piece() {
        let piece = Pick::BasePiece {
            structure: 2,
            entry: 5,
        };
        // Unselected or a different base: structure data first.
        assert_eq!(click_target(None, piece), Pick::SaveStructure(2));
        assert_eq!(
            click_target(Some(Pick::SaveStructure(1)), piece),
            Pick::SaveStructure(2)
        );
        assert_eq!(
            click_target(
                Some(Pick::BasePiece {
                    structure: 1,
                    entry: 0
                }),
                piece
            ),
            Pick::SaveStructure(2)
        );
        // Same structure selected: the piece itself.
        assert_eq!(
            click_target(Some(Pick::SaveStructure(2)), piece),
            piece
        );
        assert_eq!(
            click_target(
                Some(Pick::BasePiece {
                    structure: 2,
                    entry: 1
                }),
                piece
            ),
            piece
        );
        // Non-piece candidates pass through.
        assert_eq!(
            click_target(None, Pick::SaveSignal(3)),
            Pick::SaveSignal(3)
        );
    }
    #[test]
    fn history_back_forward_and_forward_clears_on_navigate() {
        let state = |pick| NavState {
            pick: Some(pick),
            inspect_entity: None,
            inspect_item: None,
        };
        let a = state(Pick::Pin(0));
        let b = state(Pick::SaveStructure(1));
        let c = NavState {
            pick: Some(Pick::SaveStructure(1)),
            inspect_entity: None,
            inspect_item: Some("item-1".into()),
        };
        let mut history = InspectHistory::default();
        assert!(!history.can_back() && !history.can_forward());
        history.navigate(a.clone());
        history.navigate(b.clone());
        assert!(history.can_back() && !history.can_forward());
        assert_eq!(history.go_back(c.clone()), Some(b.clone()));
        assert!(history.can_forward());
        assert_eq!(history.go_forward(b.clone()), Some(c.clone()));
        assert_eq!(history.go_back(c.clone()), Some(b));
        // A fresh navigation from here clears forward.
        history.navigate(state(Pick::Pin(0)));
        assert!(!history.can_forward());
        assert_eq!(history.go_forward(a.clone()), None);
    }
    #[test]
    fn category_palette_is_muted_and_distinguishable() {
        let colours: Vec<_> = atlas_core::Kind::ALL
            .iter()
            .map(|kind| kind_color(*kind))
            .collect();
        for colour in &colours {
            let [r, g, b, _] = colour.to_array();
            let spread = r.max(g).max(b) - r.min(g).min(b);
            // Desaturated toward the chrome palette: no channel
            // spread near the old rainbow values (up to 175).
            assert!(spread <= 125, "{colour:?} spread {spread}");
        }
        // Every category keeps its own colour (Lifepod and Landmark
        // used to share one pink).
        for (i, a) in colours.iter().enumerate() {
            for b in &colours[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }
    #[test]
    fn haystack_matches_old_per_row_lowercase_search() {
        let haystack = group_haystack(
            "Fauna",
            "Peeper",
            ["Peeper".into(), "PeeperTech".into(), "Peeper [123]".into()].into_iter(),
        );
        for query in ["peeper", "fauna", "peepertech", "123"] {
            assert!(haystack.contains(query), "{query}");
        }
        assert!(!haystack.contains("reaper"));
    }
    #[test]
    fn parallel_map_preserves_order() {
        let items: Vec<i32> = (0..10000).collect();
        assert_eq!(
            parallel_map(&items, |x| x * 2),
            items.iter().map(|x| x * 2).collect::<Vec<_>>()
        );
    }
    #[test]
    fn structure_labels_follow_their_category_toggles() {
        // Screenshot state: Vehicles and Lifepod off, so no
        // vehicle or Lifepod floor-plan label may paint.
        for kind in ["Seamoth", "PrawnSuit", "Cyclops"] {
            assert!(!structure_kind_enabled(kind, false, true, true), "{kind}");
            assert!(structure_kind_enabled(kind, true, false, false), "{kind}");
        }
        assert!(!structure_kind_enabled("Lifepod", true, false, true));
        assert!(structure_kind_enabled("Lifepod", false, true, false));
        assert!(!structure_kind_enabled("Constructable", true, true, false));
        assert!(structure_kind_enabled("Constructable", false, false, true));
        // A base plan is governed by the Floor Plans toggle
        // itself, checked by the caller.
        assert!(structure_kind_enabled("Base", false, false, false));
    }
}
