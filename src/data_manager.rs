//! Import Data UI and the shared section catalogue surface.
//! Sections, dependencies and status come from the embedded
//! import registry (`crate::import_registry`); this module does
//! not implement extraction itself.
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, mpsc},
    thread,
};

pub use crate::import_registry::{Part, SectionState, SectionStatus, aggregate_state};

pub fn parts_for(game: atlas_core::Game) -> Vec<&'static Part> {
    crate::import_registry::sections_for(game)
}

/// Advanced setup parts are exactly the registry sections for
/// the game. Terrain grids, mesh, palette, mapping and Mesh
/// Depth are map artifacts, never sections.
pub fn setup_parts(game: atlas_core::Game) -> Vec<&'static Part> {
    parts_for(game)
}

/// Default-off unfinished sections, in registry order.
pub const UNFINISHED_KEYS: [&str; 6] = [
    "alien-arch-links",
    "brine-pools",
    "aurora-models",
    "base-models",
    "object-models",
    "fragment-models",
];

pub const MAP_OBJECTS_KEYS: [&str; 5] = [
    "world",
    "item-data",
    "sites",
    "save-floorplans",
    "pda-signal-icons",
];
/// Map Overlays composite. Precursor Arch Links and Brine Pools are
/// Unfinished, never overlays.
pub const MAP_OVERLAYS_KEYS: [&str; 5] = [
    "lifepod",
    "aurora-shape",
    "aurora-hazards",
    "sea-treader",
    "vehicle-bay",
];
pub const BASE_KEYS: [&str; 3] = ["builder-catalogue", "placement-rules", "builder-models"];
pub const ENCYCLOPEDIA_KEYS: [&str; 5] = [
    "encyclopedia-entries",
    "encyclopedia-images",
    "encyclopedia-statistics",
    "encyclopedia-acquisition",
    "encyclopedia-game-reference",
];
pub const CRAFTING_KEYS: [&str; 2] = ["recipes", "icons"];
pub const EVENTS_KEYS: [&str; 2] = ["event-entries", "audio"];
pub const TOOLS_KEYS: [&str; 8] = [
    "blueprint-rules",
    "scanner-rules",
    "temperature-rules",
    "fuel-power-rules",
    "command-rules",
    "food-rules",
    "garden-rules",
    "renewable-rules",
];

/// Registry sections for an explicit key list, in list order,
/// filtered to the game's supported sections.
pub fn parts_for_keys(game: atlas_core::Game, keys: &[&str]) -> Vec<&'static Part> {
    let parts = parts_for(game);
    keys.iter()
        .filter_map(|key| parts.iter().find(|part| part.key == *key).copied())
        .collect()
}

/// Row label: the registry label, so Setup and Import Data
/// name every section the same way (Event Entries, Event
/// Audio, Object Reference, Food/Water and the rest).
pub fn display_label(part: &Part) -> &str {
    &part.label
}

#[cfg(test)]
pub fn setup_part_default(key: &str) -> bool {
    crate::import_registry::section(key).is_some_and(|part| part.default)
}

pub fn default_setup_sections(game: atlas_core::Game) -> BTreeSet<String> {
    setup_parts(game)
        .into_iter()
        .filter(|part| part.default)
        .map(|part| part.key.clone())
        .collect()
}

/// Direct prerequisites of one section: registry `requires`
/// only. No implicit edges are inferred from file ownership or
/// tool inputs.
pub fn setup_part_dependencies(game: atlas_core::Game, key: &str) -> Vec<String> {
    let parts = setup_parts(game);
    let Some(part) = parts.iter().find(|part| part.key == key) else {
        return Vec::new();
    };
    part.requires
        .iter()
        .filter(|dependency| parts.iter().any(|part| &part.key == *dependency))
        .cloned()
        .collect()
}

/// Toggle one setup section with visible dependencies: checking
/// auto-checks transitive prerequisites; unchecking unchecks
/// transitive dependents.
pub fn toggle_setup_section(
    selected: &mut BTreeSet<String>,
    game: atlas_core::Game,
    key: &str,
    value: bool,
) {
    if value {
        let mut stack = vec![key.to_owned()];
        while let Some(current) = stack.pop() {
            if selected.insert(current.clone()) {
                stack.extend(setup_part_dependencies(game, &current));
            }
        }
    } else {
        selected.remove(key);
        loop {
            let dependents: Vec<String> = selected
                .iter()
                .filter(|candidate| {
                    setup_part_dependencies(game, candidate)
                        .iter()
                        .any(|dependency| !selected.contains(dependency))
                })
                .cloned()
                .collect();
            if dependents.is_empty() {
                break;
            }
            for dependent in dependents {
                selected.remove(&dependent);
            }
        }
    }
}

/// Expand a saved setup selection: exact registry section keys
/// and checkbox ids only. Legacy grouped aliases are dropped,
/// never expanded, so an old selection cannot silently opt into
/// sections it never named.
pub fn expand_setup_sections(
    game: atlas_core::Game,
    keys: impl IntoIterator<Item = String>,
) -> BTreeSet<String> {
    let valid: BTreeSet<String> = setup_parts(game)
        .into_iter()
        .map(|part| part.key.clone())
        .collect();
    let mut expanded = BTreeSet::new();
    for key in keys {
        if valid.contains(&key) {
            toggle_setup_section(&mut expanded, game, &key, true);
        } else if let Some(checkbox) = crate::import_registry::checkbox(&key) {
            for section in &checkbox.sections {
                if valid.contains(section) {
                    toggle_setup_section(&mut expanded, game, section, true);
                }
            }
        }
    }
    expanded
}

/// Section statuses from the shared v2 status engine, cached by
/// manifest/failure metadata stamp checked at most four times a
/// second. Every supported section is present in the map,
/// Not Imported included.
pub fn section_statuses_cached(
    game: atlas_core::Game,
    root: &Path,
) -> BTreeMap<String, SectionState> {
    type Stamp = Vec<(String, u64, u128)>;
    struct Cached {
        stamp: Stamp,
        checked_at: std::time::Instant,
        statuses: BTreeMap<String, SectionState>,
    }
    static CACHE: OnceLock<
        std::sync::Mutex<std::collections::HashMap<(atlas_core::Game, PathBuf), Cached>>,
    > = OnceLock::new();
    fn file_stamp(path: &Path) -> (u64, u128) {
        std::fs::metadata(path)
            .map(|metadata| {
                (
                    metadata.len(),
                    metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|duration| duration.as_nanos())
                        .unwrap_or(0),
                )
            })
            .unwrap_or_default()
    }
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let key = (game, root.to_path_buf());
    {
        let cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.get(&key)
            && entry.checked_at.elapsed() < std::time::Duration::from_millis(250)
        {
            return entry.statuses.clone();
        }
    }
    let mut stamp: Stamp = Vec::new();
    {
        let name = "manifest.json";
        let (len, modified) = file_stamp(&root.join(name));
        stamp.push((name.into(), len, modified));
    }
    let failures_path = crate::import_failures::path_for_data(root);
    let (len, modified) = file_stamp(&failures_path);
    stamp.push(("import-failures".into(), len, modified));
    for part in setup_parts(game) {
        let manifest = root.join("sections").join(&part.key).join("section.json");
        let (len, modified) = file_stamp(&manifest);
        stamp.push((part.key.clone(), len, modified));
        for file in &part.files {
            let (len, modified) = file_stamp(&root.join(file));
            stamp.push((file.clone(), len, modified));
        }
    }
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = cache.get_mut(&key)
        && entry.stamp == stamp
    {
        entry.checked_at = std::time::Instant::now();
        return entry.statuses.clone();
    }
    let statuses = crate::import_registry::section_statuses(root, game);
    cache.insert(
        key,
        Cached {
            stamp,
            checked_at: std::time::Instant::now(),
            statuses: statuses.clone(),
        },
    );
    statuses
}

/// Entire-section key for a registry group.
pub fn group_key(group: &str) -> String {
    match group {
        "Base Planning" => "base-planning".into(),
        "Tools" => "tools".into(),
        other => other.to_lowercase(),
    }
}

/// Registry group an entire-section key imports, if any.
fn group_for_key(key: &str) -> Option<&'static str> {
    match key {
        "map" => Some("Map"),
        "encyclopedia" => Some("Encyclopedia"),
        "crafting" => Some("Crafting"),
        "events" => Some("Events"),
        "base-planning" => Some("Base Planning"),
        "tools" => Some("Tools"),
        _ => None,
    }
}

/// Files owned by a row's member sections.
#[cfg(test)]
pub fn owned_for(game: atlas_core::Game, key: &str) -> Vec<String> {
    member_section_keys(game, key)
        .iter()
        .filter_map(|member| crate::import_registry::section(member))
        .flat_map(|part| part.files.iter().cloned())
        .collect()
}

/// Exact member section keys behind a row/group key. The
/// registry `requires` closure is an import-plan concern only:
/// deleting or sizing a row must not pull in its prerequisites.
pub fn member_section_keys(game: atlas_core::Game, key: &str) -> Vec<String> {
    let supported = |wanted: &[&str]| {
        parts_for_keys(game, wanted)
            .into_iter()
            .map(|part| part.key.clone())
            .collect::<Vec<_>>()
    };
    let mut keys: Vec<String> = match key {
        "all" => default_setup_sections(game).into_iter().collect(),
        "unfinished" => supported(&UNFINISHED_KEYS),
        "map-objects" => supported(&MAP_OBJECTS_KEYS),
        "map-overlays" => supported(&MAP_OVERLAYS_KEYS),
        "base-planning" => supported(&BASE_KEYS),
        "tools" => supported(&TOOLS_KEYS),
        "encyclopedia" => supported(&ENCYCLOPEDIA_KEYS),
        "crafting" => supported(&CRAFTING_KEYS),
        "events" => supported(&EVENTS_KEYS),
        _ => {
            if let Some(group) = group_for_key(key) {
                parts_for(game)
                    .into_iter()
                    .filter(|part| part.group == group && !part.unfinished)
                    .map(|part| part.key.clone())
                    .collect()
            } else if parts_for(game).iter().any(|part| part.key == key) {
                vec![key.to_owned()]
            } else {
                Vec::new()
            }
        }
    };
    keys.sort();
    keys.dedup();
    keys
}

/// Option keys a section import attempts: the key itself plus
/// every exact section it imports, so per-section success
/// evidence can clear each previous Failed Import.
pub fn section_option_keys(game: atlas_core::Game, key: &str) -> Vec<String> {
    let mut keys = vec![key.to_owned()];
    keys.extend(member_section_keys(game, key));
    // Importing a section also imports its declared prerequisites,
    // so their failure records clear with it.
    let mut queue = keys.clone();
    while let Some(current) = queue.pop() {
        for dependency in setup_part_dependencies(game, &current) {
            if !keys.contains(&dependency) {
                keys.push(dependency.clone());
                queue.push(dependency);
            }
        }
    }
    keys.sort();
    keys.dedup();
    keys
}

// Map datasets are loaded together; replacing one invalidates the current in-memory map.
pub fn affects_map(key: &str) -> bool {
    matches!(key, "all" | "map" | "map-objects" | "map-overlays")
        || crate::import_registry::section(key).is_some_and(|part| part.group == "Map")
}

fn size(path: &Path) -> (u64, u64) {
    crate::import_registry::tree_size(path)
}

/// One immutable filesystem summary for Import Data, derived
/// from the same v2 status engine as Setup so the two screens
/// cannot disagree. Per-row totals add modular map artifacts
/// for the All Default Sections, Map and Unfinished rows; the
/// All Default Sections total covers the default sections plus
/// ordinary map artifacts only, never Unfinished data.
struct Snapshot {
    game: atlas_core::Game,
    root: PathBuf,
    statuses: BTreeMap<String, SectionState>,
    /// Per-row (present files, bytes).
    totals: BTreeMap<String, (u64, u64)>,
    invalid_events: bool,
}
impl Snapshot {
    fn read(game: atlas_core::Game, root: &Path) -> Self {
        let statuses = crate::import_registry::section_statuses(root, game);
        let invalid_events =
            root.join("events.json").is_file() && crate::events::load_document(root).is_err();
        let artifacts_root = atlas_core::map_artifacts::artifacts_root(root);
        let artifacts = ["grids", "meshes", "palette", "mappings"]
            .iter()
            .map(|name| size(&artifacts_root.join(name)))
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        // Terrain card total excludes the shared Texture Palette,
        // which is listed in the Map card above it.
        let terrain = ["grids", "meshes", "mappings"]
            .iter()
            .map(|name| size(&artifacts_root.join(name)))
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        let mesh_depth = size(&artifacts_root.join("mesh-depth"));
        let mut row_keys: Vec<String> = vec![
            "all".into(),
            "unfinished".into(),
            "map-objects".into(),
            "map-overlays".into(),
        ];
        for group in [
            "Map",
            "Encyclopedia",
            "Crafting",
            "Events",
            "Base Planning",
            "Tools",
        ] {
            row_keys.push(group_key(group));
        }
        row_keys.extend(parts_for(game).into_iter().map(|part| part.key.clone()));
        let mut totals: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        for key in row_keys {
            // All Default Sections totals cover exactly the
            // default section set its import selects, so its
            // status and size describe the same data.
            let members: Vec<String> = member_section_keys(game, &key);
            let mut total = (0_u64, 0_u64);
            for member in &members {
                if let Some(state) = statuses.get(member)
                    && state.status != SectionStatus::NotImported
                {
                    total.1 += state.bytes;
                    if let Some(part) = crate::import_registry::section(member) {
                        total.0 += part
                            .files
                            .iter()
                            .map(|name| size(&root.join(name)).0)
                            .sum::<u64>();
                    }
                }
            }
            if key == "all" {
                total.0 += artifacts.0;
                total.1 += artifacts.1;
            }
            if key == "map" {
                // Map Features owns Texture Palette only; terrain
                // artifacts belong to the Map Terrain card.
                let palette = size(&artifacts_root.join("palette"));
                total.0 += palette.0;
                total.1 += palette.1;
            }
            if key == "unfinished" {
                total.0 += mesh_depth.0;
                total.1 += mesh_depth.1;
            }
            totals.insert(key, total);
        }
        totals.insert("terrain".into(), terrain);
        Self {
            game,
            root: root.to_path_buf(),
            statuses,
            totals,
            invalid_events,
        }
    }
    fn status(&self, key: &str) -> (u64, u64) {
        self.totals.get(key).copied().unwrap_or_default()
    }
}
fn amount(bytes: u64) -> String {
    crate::format::size_bytes(bytes)
}

/// Status, Time and Size columns for one row or group, shared by
/// advanced Setup and Import Data so both screens read alike.
/// Status is Imported, Partial, Out of Date, Not Imported or
/// Failed Import;
/// Size is the actual imported size when data is present, else
/// the estimate; Time is the rough import/reimport estimate.
/// Missing registry values still show a rough estimate, never
/// Unknown.
#[derive(Clone, Debug)]
pub struct RowInfo {
    pub status: String,
    pub status_color: egui::Color32,
    pub time: String,
    pub size: String,
}

impl RowInfo {
    pub fn new(status: &str, time: String, size: String) -> Self {
        let status_color = match status {
            "Imported" => crate::ui_polish::GREEN(),
            "Partial" | "Out of Date" => crate::ui_polish::GOLD(),
            "Failed Import" => crate::ui_polish::RED(),
            _ => crate::ui_polish::MUTED(),
        };
        Self {
            status: status.to_owned(),
            status_color,
            time,
            size,
        }
    }

    /// Row info from an aggregate setup state plus the estimate
    /// for the same keys. `actual_bytes` overrides the state's
    /// bytes when the caller measured them separately.
    pub fn from_state(
        state: Option<SectionState>,
        estimate: (f64, f64, bool),
        inferred: bool,
    ) -> Self {
        let (bytes, seconds, unknown) = estimate;
        let time = if seconds > 0.0 {
            let range = crate::estimates::time_range(seconds);
            if unknown || inferred {
                format!("~{range}")
            } else {
                range
            }
        } else {
            "~1min".into()
        };
        let status = match state {
            Some(state) if state.status == SectionStatus::FailedImport => "Failed Import",
            Some(state) if state.status == SectionStatus::Imported => "Imported",
            Some(state) if state.status == SectionStatus::Stale => "Out of Date",
            Some(state) if state.status == SectionStatus::NotImported => "Not Imported",
            Some(_) => "Partial",
            None => "Not Imported",
        };
        let size = match state {
            Some(state) if state.bytes > 0 => amount(state.bytes),
            _ if bytes > 0.0 => {
                let range = crate::estimates::size_range(bytes);
                if unknown || inferred {
                    format!("~{range}")
                } else {
                    range
                }
            }
            _ => "~1MB".into(),
        };
        Self::new(status, time, size)
    }
}

/// Column widths for one row: label flexes, Status/Time/Size keep
/// readable widths and compress proportionally at narrow widths
/// instead of introducing a horizontal scrollbar. `trailing` is
/// the width reserved after Size (Import Data action buttons).
pub fn row_widths(
    ui: &egui::Ui,
    _info: &RowInfo,
    available: f32,
    trailing: f32,
) -> (f32, f32, f32, f32) {
    let gap = crate::ui_polish::SPACE_SM;
    let fixed = trailing + gap * if trailing > 0.0 { 4.0 } else { 3.0 };
    let room = (available - fixed).max(0.0);
    // Exact shared geometry: every row and group reserves the
    // same Status, Time and Size columns, whatever its own values
    // are. The label flexes and truncates. Only a genuinely
    // narrow row compresses the three value columns together;
    // action columns never compress or wrap.
    let content =
        |value: &str| crate::ui_polish::text_width(ui, value) + crate::ui_polish::SPACE_XS;
    let mut status = content("Failed Import");
    let mut time = content("~10-20min");
    let mut size = content("~3.5-4.7GB");
    let label_min = 140.0_f32.min(room * 0.35);
    if room < label_min + status + time + size {
        let scale = ((room - label_min) / (status + time + size)).clamp(0.35, 1.0);
        status *= scale;
        time *= scale;
        size *= scale;
    }
    let label = (room - status - time - size).max(24.0);
    (label, status, time, size)
}

/// One row with separate Status, Time and Size columns. The
/// label closure receives the label column width; the trailing
/// closure renders action buttons in the reserved width, or
/// nothing when `trailing` is zero.
pub struct ColumnsRowResponse {
    pub rect: egui::Rect,
    pub trailing_rect: Option<egui::Rect>,
}

/// Whether this frame's primary click landed on `rect` without
/// landing on an interactive exclusion (group checkbox or action
/// buttons). Used by collapsible group headers so the whole top
/// row toggles while its controls keep their own clicks. A drag
/// that started on the row and moved is scrolling, not a click.
pub fn header_row_clicked(ui: &egui::Ui, rect: egui::Rect, excluded: &[egui::Rect]) -> bool {
    ui.input(|input| {
        input.pointer.primary_clicked()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|pos| rect.contains(pos))
            && !excluded.iter().any(|excluded| {
                input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| excluded.contains(pos))
            })
    })
}

pub fn columns_row(
    ui: &mut egui::Ui,
    info: &RowInfo,
    trailing: f32,
    label: impl FnOnce(&mut egui::Ui, f32),
    trailing_content: impl FnOnce(&mut egui::Ui),
) -> ColumnsRowResponse {
    let mut trailing_content = Some(trailing_content);
    let available = ui.available_width().max(0.0);
    // Genuinely narrow: stack the whole action pair beneath the
    // row instead of wrapping Delete under Reimport or squeezing
    // the value columns into illegibility.
    let stack_actions = trailing > 0.0 && available < trailing + 430.0;
    let (label_width, status_width, time_width, size_width) = row_widths(
        ui,
        info,
        available,
        if stack_actions { 0.0 } else { trailing },
    );
    let gap = crate::ui_polish::SPACE_SM;
    let mut trailing_rect = None;
    let row = ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(
            egui::vec2(label_width, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(label_width);
                label(ui, label_width);
            },
        );
        // Out of Date and Partial carry their remedy on hover;
        // the other columns keep the full text as their hover.
        let status_hover = match info.status.as_str() {
            "Out of Date" => "Imported data is out of date. Reimport to update it.",
            "Partial" => "Only part of this data is imported. Import to complete it.",
            _ => info.status.as_str(),
        };
        for (width, text, color, hover) in [
            (status_width, &info.status, info.status_color, status_hover),
            (
                time_width,
                &info.time,
                crate::ui_polish::MUTED(),
                info.time.as_str(),
            ),
            (
                size_width,
                &info.size,
                crate::ui_polish::MUTED(),
                info.size.as_str(),
            ),
        ] {
            ui.add_space(gap);
            ui.allocate_ui_with_layout(
                egui::vec2(width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(width);
                    crate::ui_polish::list_label(
                        ui,
                        width,
                        egui::RichText::new(text).color(color),
                        hover,
                    );
                },
            );
        }
        if trailing > 0.0 && !stack_actions {
            ui.add_space(gap);
            let allocated = ui.allocate_ui_with_layout(
                egui::vec2(trailing, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(trailing);
                    if let Some(content) = trailing_content.take() {
                        content(ui);
                    }
                },
            );
            trailing_rect = Some(allocated.response.rect);
        }
    });
    let mut rect = row.response.rect;
    if stack_actions {
        let actions = ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space((available - trailing).max(0.0));
            let allocated = ui.allocate_ui_with_layout(
                egui::vec2(trailing, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(trailing);
                    if let Some(content) = trailing_content.take() {
                        content(ui);
                    }
                },
            );
            trailing_rect = Some(allocated.response.rect);
        });
        rect = rect.union(actions.response.rect);
    }
    ColumnsRowResponse {
        rect,
        trailing_rect,
    }
}

/// Collapsing triangle in its fixed slot; returns true on click.
/// Group headers keep their own open state in the caller so
/// Setup defaults are exact on every open.
pub fn triangle_toggle(ui: &mut egui::Ui, open: bool) -> bool {
    let height = crate::ui_polish::row_height(ui);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(18.0, height), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let color = ui.style().interact(&response).text_color();
        crate::ui_polish::paint_collapsing_triangle(ui, rect, if open { 1.0 } else { 0.0 }, color);
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}
/// Artifacts a delete row owns, enumerated from the dataset so
/// All/Map/Unfinished delete exactly what is present. Nothing
/// expands to dependents: All Default Sections and Map keep
/// Mesh Depth (Unfinished owns it), mesh/grid rows keep their
/// mapping/Mesh Depth unless named.
fn delete_artifacts(root: &Path, key: &str) -> Vec<crate::import_registry::ArtifactSelection> {
    use crate::import_registry::ArtifactSelection;
    let base = atlas_core::map_artifacts::artifacts_root(root);
    let mut artifacts = Vec::new();
    let add_dir = |kind: &str, folder: &str, artifacts: &mut Vec<ArtifactSelection>| {
        if let Ok(entries) = std::fs::read_dir(base.join(folder)) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    artifacts.push(ArtifactSelection::new(
                        kind,
                        &entry.file_name().to_string_lossy(),
                    ));
                }
            }
        }
    };
    match key {
        "all" => {
            add_dir("grids", "grids", &mut artifacts);
            add_dir("mesh", "meshes", &mut artifacts);
            add_dir("mapping", "mappings", &mut artifacts);
            if base.join("palette").exists() {
                artifacts.push(ArtifactSelection::new("palette", "palette"));
            }
        }
        "map" if base.join("palette").exists() => {
            artifacts.push(ArtifactSelection::new("palette", "palette"));
        }
        "unfinished" => add_mesh_depth(&base, &mut artifacts),
        _ => {}
    }
    fn add_mesh_depth(base: &Path, artifacts: &mut Vec<crate::import_registry::ArtifactSelection>) {
        if let Ok(entries) = std::fs::read_dir(base.join("mesh-depth")) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some((mesh, grid)) = name.split_once("--") {
                    artifacts.push(crate::import_registry::ArtifactSelection::mesh_depth(
                        mesh, grid,
                    ));
                }
            }
        }
    }
    artifacts
}

/// Failure records a successful row delete clears: the row's
/// own section keys plus artifact failures in the same scope
/// the row's status reports. All Default Sections therefore
/// keeps Unfinished section and Mesh Depth failures, exactly
/// as its delete keeps that data.
fn delete_failure_keys(
    game: atlas_core::Game,
    key: &str,
    existing: impl IntoIterator<Item = String>,
) -> Vec<String> {
    let mut keys = vec![key.to_owned()];
    keys.extend(section_option_keys(game, key));
    for failure_key in existing {
        let in_scope = failure_key.starts_with("map-artifact:")
            && match key {
                "all" => !failure_key.starts_with("map-artifact:mesh-depth:"),
                "map" => failure_key.starts_with("map-artifact:palette:"),
                "unfinished" => failure_key.starts_with("map-artifact:mesh-depth:"),
                _ => false,
            };
        if in_scope && !keys.contains(&failure_key) {
            keys.push(failure_key);
        }
    }
    keys
}

pub enum Action {
    Restart,
    Import(String),
    Delete(String),
    Profile(crate::map_imports::Request),
}
/// Parsed failure record with its source path and file stamp.
type FailuresCache = (
    PathBuf,
    (u64, u128),
    Arc<BTreeMap<String, crate::import_failures::Failure>>,
);

#[derive(Default)]
pub struct Manager {
    confirm: Option<(String, String)>,
    snapshot: Option<Snapshot>,
    status_receiver: Option<mpsc::Receiver<Snapshot>>,
    status_dirty: bool,
    status_failed: bool,
    /// Failure record parsed once per metadata change, shared by
    /// every row in a frame instead of re-reading and re-parsing
    /// import-failures.json per row per frame.
    failures_cache: Option<FailuresCache>,
    worker: Option<mpsc::Receiver<(String, Result<(), String>)>>,
    worker_key: String,
    pub message: Option<String>,
    pub imports_busy: bool,
    /// Group open state. Every Import Data section/group starts
    /// collapsed in a fresh state, headers and status visible;
    /// Advanced Setup keeps its own defaults.
    open: BTreeMap<String, bool>,
}
impl Manager {
    pub fn invalidate(&mut self) {
        self.status_dirty = true;
        self.status_failed = false;
        self.failures_cache = None;
    }
    fn failures(&mut self, root: &Path) -> Arc<BTreeMap<String, crate::import_failures::Failure>> {
        let path = crate::import_failures::path_for_data(root);
        let stamp = std::fs::metadata(&path)
            .map(|metadata| {
                (
                    metadata.len(),
                    metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|duration| duration.as_nanos())
                        .unwrap_or(0),
                )
            })
            .unwrap_or_default();
        if let Some((cached_root, cached_stamp, failures)) = &self.failures_cache
            && cached_root == root
            && *cached_stamp == stamp
        {
            return failures.clone();
        }
        let failures = Arc::new(crate::import_failures::failures_for_data(root));
        self.failures_cache = Some((root.to_path_buf(), stamp, failures.clone()));
        failures
    }
    fn refresh_status(&mut self, ctx: &egui::Context, game: atlas_core::Game, root: &Path) {
        if let Some(result) = crate::worker::poll(&mut self.status_receiver) {
            match result {
                Ok(snapshot) if snapshot.root == root && snapshot.game == game => {
                    self.snapshot = Some(snapshot)
                }
                Ok(_) => {}
                Err(error) => {
                    self.message = Some(error.into());
                    self.status_failed = true;
                }
            }
        }
        let needs_read = !self.status_failed
            && (self.status_dirty
                || self
                    .snapshot
                    .as_ref()
                    .is_none_or(|s| s.root != root || s.game != game));
        if needs_read && self.status_receiver.is_none() {
            self.status_dirty = false;
            let root = root.to_path_buf();
            self.status_receiver = Some(crate::worker::spawn(ctx.clone(), move || {
                Snapshot::read(game, &root)
            }));
        }
        if self.status_receiver.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    fn cached_status(&self, game: atlas_core::Game, root: &Path, key: &str) -> (u64, u64) {
        self.snapshot
            .as_ref()
            .filter(|s| s.root == root && s.game == game)
            .map(|s| s.status(key))
            .unwrap_or_default()
    }
    pub fn is_busy(&self) -> bool {
        self.worker.is_some()
    }
    pub fn poll(&mut self) -> Option<(String, Result<(), String>)> {
        let result = crate::worker::poll(&mut self.worker)?
            .unwrap_or_else(|error| (self.worker_key.clone(), Err(error.into())));
        self.invalidate();
        self.message = Some(match &result.1 {
            Ok(()) => {
                "Imported data deleted. Your saved plans, markers and checklists were kept.".into()
            }
            Err(e) => e.clone(),
        });
        Some(result)
    }
    pub fn delete(&mut self, game: atlas_core::Game, root: PathBuf, key: String) {
        let (tx, rx) = mpsc::channel();
        self.worker_key = key.clone();
        self.worker = Some(rx);
        self.message = Some("Deleting imported data…".into());
        thread::spawn(move || {
            // Serialise against queued/running imports for this
            // game (same lock the import queue holds), including
            // artifact enumeration, so the confirmed set is the
            // set that exists when the delete actually runs.
            let _dataset_guard = crate::setup::dataset_lock(game.id());
            // One orchestrator delete plan for the whole row:
            // exact sections plus the artifacts the row owns.
            // "all" is All Default Sections, so its members are
            // the default sections only, never Unfinished.
            let sections: Vec<String> = member_section_keys(game, &key);
            let artifacts = delete_artifacts(&root, &key);
            let scratch = crate::setup::app_dir().join("import-work").join(game.id());
            let plan = serde_json::json!({
                "action": "delete",
                "game_id": game.id(),
                "game": "",
                "output": crate::common::normalize_windows_path(&root),
                "scratch": crate::common::normalize_windows_path(&scratch),
                "failure_file": crate::common::normalize_windows_path(&crate::import_failures::path_for_data(&root)),
                "sections": sections,
                "intermediates": [],
                "verbose": false,
                "script_status_file": crate::common::normalize_windows_path(
                    &crate::debug_import_menu::status_file_for_data(&root)
                ),
                "artifacts": artifacts,
                // All/Map free the composed views too: they
                // hardlink artifact files, so keeping them would
                // keep the disk space. Other rows keep views.
                "delete_composed_views": matches!(key.as_str(), "all" | "map"),
            });
            let result = (|| -> Result<(), String> {
                std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
                let plan_path = scratch.join(format!(
                    "delete-plan-{}-{}.json",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos()
                ));
                std::fs::write(&plan_path, plan.to_string()).map_err(|e| e.to_string())?;
                let python = crate::setup::local_python()?;
                let mut command = crate::process::command(python);
                crate::setup::pin_root_env(&mut command, &crate::setup::app_dir(), game.id());
                command
                    .arg("-u")
                    .arg(crate::setup::resources().join("importer/orchestrator.py"))
                    .arg("--plan-file")
                    .arg(&plan_path);
                let output = crate::process::output_capped(
                    &mut command,
                    std::time::Duration::from_secs(300),
                    1024 * 1024,
                    1024 * 1024,
                );
                let _ = std::fs::remove_file(&plan_path);
                output.and_then(|o| {
                    if o.status.success() {
                        Ok(())
                    } else {
                        let stderr = String::from_utf8_lossy(&o.stderr).trim().to_owned();
                        let stdout = String::from_utf8_lossy(&o.stdout).trim().to_owned();
                        Err(if stderr.is_empty() { stdout } else { stderr })
                    }
                })
            })();
            if result.is_ok() {
                // Clear failure records for everything deleted,
                // in both the orchestrator and Rust key forms, so
                // a stale Failed Import cannot outlive the data.
                let keys = delete_failure_keys(
                    game,
                    &key,
                    crate::import_failures::failures_for_data(&root).into_keys(),
                );
                let state_dir = crate::import_failures::state_dir_for_data(&root);
                if let Err(error) = crate::import_failures::clear(&state_dir, keys) {
                    crate::persistence::notice(error);
                }
            }
            let _ = tx.send((key, result));
        });
    }

    fn group_open(&mut self, key: &str, default_open: bool) -> &mut bool {
        self.open.entry(key.to_owned()).or_insert(default_open)
    }

    /// Estimate keys behind a row: exact member sections.
    fn estimate_keys(&self, game: atlas_core::Game, key: &str) -> Vec<String> {
        member_section_keys(game, key)
    }

    /// Status/Time/Size for one Import Data row or group, from
    /// the snapshot's shared status engine. Returns the info
    /// plus (present count, actual bytes, failed) for actions.
    fn row_info(
        &self,
        game: atlas_core::Game,
        root: &Path,
        key: &str,
        failures: &BTreeMap<String, crate::import_failures::Failure>,
    ) -> (RowInfo, u64, u64, bool) {
        let snapshot = self
            .snapshot
            .as_ref()
            .filter(|s| s.root == root && s.game == game);
        let (count, bytes) = self.cached_status(game, root, key);
        let member_keys = self.estimate_keys(game, key);
        let member_refs: Vec<&str> = member_keys.iter().map(String::as_str).collect();
        let aggregate = snapshot.and_then(|s| aggregate_state(&s.statuses, &member_refs));
        let artifact_failed = failures.keys().any(|failure_key| {
            failure_key.starts_with("map-artifact:")
                && match key {
                    // All Default Sections status covers the
                    // default set only: a Mesh Depth failure
                    // belongs to the Unfinished row.
                    "all" => !failure_key.starts_with("map-artifact:mesh-depth:"),
                    "map" => failure_key.starts_with("map-artifact:palette:"),
                    "unfinished" => failure_key.starts_with("map-artifact:mesh-depth:"),
                    _ => false,
                }
        });
        let failed = aggregate.is_some_and(|state| state.status == SectionStatus::FailedImport)
            || artifact_failed
            || (snapshot.is_some_and(|s| s.invalid_events)
                && matches!(key, "all" | "events" | "event-entries"));
        // Rough reimport time even when already imported: an
        // imported row must not read Unknown or zero.
        let estimate =
            crate::estimates::aggregate_for(game, &member_keys, &[], &Default::default());
        let state = if failed {
            Some(SectionState::new(SectionStatus::FailedImport, bytes))
        } else {
            aggregate.map(|mut state| {
                // Row bytes include modular artifacts for
                // All Default Sections, Map and Unfinished;
                // the aggregate is sections.
                state.bytes = bytes.max(state.bytes);
                state
            })
        };
        let mut info = RowInfo::from_state(state, estimate, false);
        if snapshot.is_none() && !failed {
            info.status = "Loading".into();
            info.status_color = crate::ui_polish::MUTED();
        }
        (info, count, bytes, failed)
    }

    /// Import/Reimport and Delete buttons for one row. Import
    /// starts immediately through the setup routing; Delete asks
    /// once, in the confirmation dialog.
    fn action_buttons(
        &mut self,
        ui: &mut egui::Ui,
        key: &str,
        label: &str,
        count: u64,
        failed: bool,
        ready: bool,
    ) -> Option<Action> {
        let mut action = None;
        let import_label = if count == 0 || failed {
            "Import"
        } else {
            "Reimport"
        };
        let row_height = crate::ui_polish::row_height(ui);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = crate::ui_polish::SPACE_SM;
            let import = ui.add_enabled(
                self.worker.is_none() && ready,
                egui::Button::new(import_label).min_size(egui::vec2(
                    crate::ui_polish::button_width(ui, "Regenerate"),
                    row_height,
                )),
            );
            if !ready {
                import.disabled_hover_text_once("Calculating imported sizes…");
            } else if self.worker.is_some() {
                import.disabled_hover_text_once("Wait for the current deletion to finish.");
            } else if import.clicked() {
                action = Some(Action::Import(key.into()));
            }
            // No Delete button at all when nothing is imported:
            // a disabled danger button still reads as an action.
            // The reserved width keeps rows aligned.
            let delete_width = crate::ui_polish::button_width(ui, "Delete…");
            if count == 0 {
                ui.allocate_exact_size(egui::vec2(delete_width, row_height), egui::Sense::hover());
                return;
            }
            let delete = ui.add_enabled(
                self.worker.is_none() && !self.imports_busy,
                crate::ui_polish::danger_button("Delete…")
                    .min_size(egui::vec2(delete_width, row_height)),
            );
            if self.worker.is_some() || self.imports_busy {
                delete
                    .disabled_hover_text_once("Wait for the current import or deletion to finish.");
            } else if delete.clicked() {
                self.confirm = Some((key.into(), label.into()));
            }
        });
        action
    }

    fn actions_width(ui: &egui::Ui) -> f32 {
        crate::ui_polish::button_width(ui, "Regenerate")
            + crate::ui_polish::button_width(ui, "Delete…")
            + crate::ui_polish::SPACE_SM
    }

    /// One section row: label, Status, Time, Size, actions.
    #[allow(clippy::too_many_arguments)] // row inputs mirror the section catalogue entry
    fn row(
        &mut self,
        ui: &mut egui::Ui,
        game: atlas_core::Game,
        root: &Path,
        key: &str,
        label: &str,
        failures: &BTreeMap<String, crate::import_failures::Failure>,
        actions: bool,
    ) -> Option<Action> {
        let (info, count, _, failed) = self.row_info(game, root, key, failures);
        let ready = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.root == root && s.game == game);
        let trailing = if actions {
            Self::actions_width(ui)
        } else {
            0.0
        };
        let display = crate::identifiers::id_label(label, key);
        let mut action = None;
        // Split borrows: the label closure needs nothing, the
        // trailing closure needs the manager for its buttons.
        let manager = &mut *self;
        columns_row(
            ui,
            &info,
            trailing,
            |ui, width| {
                crate::ui_polish::list_label(ui, width, egui::RichText::new(&display), &display);
            },
            |ui| {
                if actions {
                    action = manager.action_buttons(ui, key, label, count, failed, ready);
                }
            },
        );
        action
    }

    /// Group card with a collapsing header row carrying the
    /// group's Status, Time, Size and actions, then its rows.
    /// `body` returns an action from a child row, if any.
    #[allow(clippy::too_many_arguments)] // card inputs mirror the group catalogue entry
    fn group_card(
        &mut self,
        ui: &mut egui::Ui,
        game: atlas_core::Game,
        root: &Path,
        group_key_name: &str,
        title: &str,
        default_open: bool,
        failures: &BTreeMap<String, crate::import_failures::Failure>,
        body: impl FnOnce(&mut Self, &mut egui::Ui) -> Option<Action>,
    ) -> Option<Action> {
        let mut action = None;
        let mut open = *self.group_open(group_key_name, default_open);
        crate::ui_polish::card_compact(ui, |ui| {
            let (info, count, _, failed) = self.row_info(game, root, group_key_name, failures);
            let ready = self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.root == root && s.game == game);
            let trailing = Self::actions_width(ui);
            let manager = &mut *self;
            let mut toggle = false;
            let header = columns_row(
                ui,
                &info,
                trailing,
                |ui, width| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        toggle = triangle_toggle(ui, open);
                        let title_width = (width - 18.0).max(24.0);
                        crate::ui_polish::list_label(
                            ui,
                            title_width,
                            egui::RichText::new(title).strong(),
                            title,
                        );
                    });
                },
                |ui| {
                    action =
                        manager.action_buttons(ui, group_key_name, title, count, failed, ready);
                },
            );
            let excluded: Vec<egui::Rect> = header.trailing_rect.into_iter().collect();
            if toggle || header_row_clicked(ui, header.rect, &excluded) {
                open = !open;
            }
            if open && let Some(child) = body(self, ui) {
                action = Some(child);
            }
        });
        *self.group_open(group_key_name, default_open) = open;
        action
    }

    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        game: atlas_core::Game,
        root: &Path,
        restart: bool,
        mesh_depth_enabled: bool,
        selected_terrain: &(Option<String>, Option<String>),
    ) -> Option<Action> {
        self.refresh_status(ctx, game, root);
        let failures = self.failures(root);
        let mut action = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_polish::page_header(ui, "Import Data");
            ui.horizontal_wrapped(|ui| {
                crate::ui_polish::path_label(ui, &root.display().to_string());
                let refresh = ui.add_enabled(
                    self.status_receiver.is_none(),
                    egui::Button::new("Refresh"),
                );
                if self.status_receiver.is_some() {
                    refresh
                        .clone()
                        .disabled_hover_text_once("Already refreshing…");
                }
                if refresh.clicked() {
                    self.invalidate();
                    atlas_core::map_artifacts::invalidate_status_cache(game, root);
                    ctx.request_repaint();
                }
                if self.status_receiver.is_some() {
                    ui.spinner();
                }
                // Background imports apply to map artifact jobs;
                // section imports start immediately in the
                // foreground progress view.
                let mut background = crate::map_imports::background_enabled(ui);
                if ui
                    .checkbox(&mut background, "Import Map Data in Background")
                    .hover_text_once(
                        "Queue map data imports for this game and keep using any tab while they run.",
                    )
                    .changed()
                {
                    crate::map_imports::set_background_enabled(ui, background);
                }
                let mut sections_open = None;
                crate::ui_polish::expand_collapse_all(ui, &mut sections_open);
                if let Some(open) = sections_open {
                    for key in [
                        "map",
                        "terrain",
                        "crafting",
                        "base-planning",
                        "tools",
                        "encyclopedia",
                        "events",
                        "unfinished",
                    ] {
                        self.open.insert(key.into(), open);
                    }
                }
            });
            // Keep the header row clear of the first scroll row
            // below it at narrow widths where it wraps.
            ui.add_space(crate::ui_polish::SPACE_SM);
            if let Some(message) = &self.message {
                ui.label(message);
            }
            if restart {
                ui.label("Restart Atlas to load changed map data.");
                let restart_button = ui.add_enabled(
                    !self.is_busy() && !self.imports_busy,
                    egui::Button::new("Restart Atlas"),
                );
                if self.is_busy() || self.imports_busy {
                    restart_button
                        .clone()
                        .disabled_hover_text_once("Wait for imports and deletions to finish.");
                }
                if restart_button.clicked() {
                    action = Some(Action::Restart);
                }
            }
            crate::ui_polish::central_scroll(ui, "import-data-scroll", |ui| {
                // All sits outside the card below; inset it by the
                // card border plus compact inner padding so every
                // column lines up exactly with the card rows.
                let inset = crate::ui_polish::SPACE_SM + 1.0;
                let width = (ui.available_width() - inset * 2.0).max(24.0);
                let mut all_action = None;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(inset);
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width);
                            all_action =
                                self.row(ui, game, root, "all", "All Default Sections", &failures, true);
                        },
                    );
                });
                if let Some(a) = all_action {
                    action = Some(a);
                }
                // Map, full width: Objects, Overlays, Textures,
                // then the terrain table.
                let map_action = self.group_card(
                    ui,
                    game,
                    root,
                    "map",
                    "Map Features",
                    false,
                    &failures,
                    |manager, ui| {
                        let mut action = None;
                        if let Some(a) = manager.row(
                            ui,
                            game,
                            root,
                            "map-objects",
                            "Map Objects",
                            &failures,
                            true,
                        ) {
                            action = Some(a);
                        }
                        if !parts_for_keys(game, &MAP_OVERLAYS_KEYS).is_empty()
                            && let Some(a) = manager.row(
                                ui,
                                game,
                                root,
                                "map-overlays",
                                "Map Overlays",
                                &failures,
                                true,
                            )
                        {
                            action = Some(a);
                        }
                        if let Some(request) = crate::map_imports::textures_row(
                            ui,
                            game,
                            root,
                            manager.is_busy(),
                            Self::actions_width(ui),
                        ) {
                            action = Some(Action::Profile(request));
                        }
                        action
                    },
                );
                if let Some(a) = map_action {
                    action = Some(a);
                }
                // Terrain settings in their own card, below Map
                // options, matching Advanced Setup.
                let mut terrain_open = *self.group_open("terrain", false);
                crate::ui_polish::card_compact(ui, |ui| {
                    let mut toggle = false;
                    let terrain_bytes = self.cached_status(game, root, "terrain").1;
                    let header = ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        toggle = triangle_toggle(ui, terrain_open);
                        ui.strong("Map Terrain");
                        if terrain_bytes > 0 {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Min),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(amount(terrain_bytes))
                                            .color(crate::ui_polish::MUTED()),
                                    );
                                },
                            );
                        }
                    });
                    if toggle || header_row_clicked(ui, header.response.rect, &[]) {
                        terrain_open = !terrain_open;
                    }
                    if terrain_open
                        && let Some(request) = crate::map_imports::panel(
                            ui,
                            game,
                            root,
                            self.is_busy(),
                            mesh_depth_enabled,
                        )
                    {
                        action = Some(Action::Profile(request));
                    }
                });
                *self.group_open("terrain", false) = terrain_open;
                // One full-width column of cards, in reading order.
                let left = |manager: &mut Self, ui: &mut egui::Ui| {
                    let mut action = None;
                    // Crafting and Base Planning components are
                    // informational; actions live on the group row.
                    if let Some(a) = manager.group_card(
                        ui,
                        game,
                        root,
                        "crafting",
                        "Crafting",
                        false,
                        &failures,
                        |manager, ui| {
                            for part in parts_for_keys(game, &CRAFTING_KEYS) {
                                manager.row(
                                    ui,
                                    game,
                                    root,
                                    &part.key,
                                    display_label(part),
                                    &failures,
                                    false,
                                );
                            }
                            None
                        },
                    ) {
                        action = Some(a);
                    }
                    if let Some(a) = manager.group_card(
                        ui,
                        game,
                        root,
                        "base-planning",
                        "Base Planning",
                        false,
                        &failures,
                        |manager, ui| {
                            // Real sections with real status,
                            // time and size; actions live on the
                            // group row.
                            for part in parts_for_keys(game, &BASE_KEYS) {
                                manager.row(
                                    ui,
                                    game,
                                    root,
                                    &part.key,
                                    display_label(part),
                                    &failures,
                                    false,
                                );
                            }
                            None
                        },
                    ) {
                        action = Some(a);
                    }
                    if let Some(a) = manager.group_card(
                        ui,
                        game,
                        root,
                        "tools",
                        "Tools",
                        false,
                        &failures,
                        |manager, ui| {
                            let mut action = None;
                            for part in parts_for_keys(game, &TOOLS_KEYS) {
                                if let Some(a) = manager.row(
                                    ui,
                                    game,
                                    root,
                                    &part.key,
                                    display_label(part),
                                    &failures,
                                    true,
                                ) {
                                    action = Some(a);
                                }
                            }
                            action
                        },
                    ) {
                        action = Some(a);
                    }
                    action
                };
                let right = |manager: &mut Self, ui: &mut egui::Ui| {
                    let mut action = None;
                    if let Some(a) = manager.group_card(
                        ui,
                        game,
                        root,
                        "encyclopedia",
                        "Encyclopedia",
                        false,
                        &failures,
                        |manager, ui| {
                            let mut action = None;
                            for part in parts_for_keys(game, &ENCYCLOPEDIA_KEYS) {
                                if let Some(a) = manager.row(
                                    ui,
                                    game,
                                    root,
                                    &part.key,
                                    display_label(part),
                                    &failures,
                                    true,
                                ) {
                                    action = Some(a);
                                }
                            }
                            action
                        },
                    ) {
                        action = Some(a);
                    }
                    if let Some(a) = manager.group_card(
                        ui,
                        game,
                        root,
                        "events",
                        "Events",
                        false,
                        &failures,
                        |manager, ui| {
                            let mut action = None;
                            for part in parts_for_keys(game, &EVENTS_KEYS) {
                                if let Some(a) = manager.row(
                                    ui,
                                    game,
                                    root,
                                    &part.key,
                                    display_label(part),
                                    &failures,
                                    true,
                                ) {
                                    action = Some(a);
                                }
                            }
                            action
                        },
                    ) {
                        action = Some(a);
                    }
                    if let Some(a) = manager.group_card(
                        ui,
                        game,
                        root,
                        "unfinished",
                        "Unfinished",
                        false,
                        &failures,
                        |manager, ui| {
                            let mut action = None;
                            for part in parts_for_keys(game, &UNFINISHED_KEYS) {
                                if let Some(a) = manager.row(
                                    ui,
                                    game,
                                    root,
                                    &part.key,
                                    display_label(part),
                                    &failures,
                                    true,
                                ) {
                                    action = Some(a);
                                }
                            }
                            if mesh_depth_enabled
                                && let Some(request) = crate::map_imports::mesh_depth_panel(
                                    ui,
                                    game,
                                    root,
                                    manager.is_busy(),
                                    Self::actions_width(ui),
                                    selected_terrain,
                                )
                            {
                                action = Some(Action::Profile(request));
                            }
                            action
                        },
                    ) {
                        action = Some(a);
                    }
                    action
                };
                if let Some(a) = left(self, ui) {
                    action = Some(a);
                }
                if let Some(a) = right(self, ui) {
                    action = Some(a);
                }
            });
        });
        if let Some((key, label)) = self.confirm.clone() {
            crate::ui_polish::dialog_window(
                ctx,
                "Delete imported data?",
                None,
                crate::ui_polish::DialogOptions::default().anchor_center(),
                |ui| {
                    ui.label(format!(
                        "Delete {} ({})?",
                        crate::identifiers::id_label(&label, &key),
                        amount(self.cached_status(game, root, &key).1)
                    ));
                    ui.label("Saved plans, markers and checklists are kept.");
                    if affects_map(&key) {
                        ui.label(
                            "The map will be unavailable until its missing sections are imported again.",
                        );
                    }
                    crate::ui_polish::button_group(ui, |ui| {
                        if ui.button("Cancel").clicked() {
                            self.confirm = None;
                        }
                        let delete = ui.add_enabled(
                            !self.imports_busy,
                            crate::ui_polish::danger_button("Delete Data"),
                        );
                        if self.imports_busy {
                            delete
                                .disabled_hover_text_once("Wait for the current import to finish.");
                        } else if delete.clicked() {
                            self.confirm = None;
                            action = Some(Action::Delete(key));
                        }
                    });
                },
            );
        }
        if self.worker.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn group_header_row_click_excludes_checkbox() {
        let ctx = egui::Context::default();
        let click = |pos: egui::Pos2| {
            let mut clicked = false;
            let mut checked = false;
            for events in [
                vec![egui::Event::PointerMoved(pos)],
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                }],
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
            ] {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(800.0, 200.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let info = RowInfo::new("Imported", "~1min".into(), "~1MB".into());
                            let mut checkbox_rect = egui::Rect::NOTHING;
                            let header = columns_row(
                                ui,
                                &info,
                                0.0,
                                |ui, width| {
                                    ui.horizontal_top(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        triangle_toggle(ui, true);
                                        let response = crate::ui_polish::checkbox_row_compact(
                                            ui,
                                            &mut checked,
                                            "Crafting",
                                        );
                                        checkbox_rect = response.rect;
                                        let _ = width;
                                    });
                                },
                                |_| {},
                            );
                            if header_row_clicked(ui, header.rect, &[checkbox_rect]) {
                                clicked = true;
                            }
                        });
                    },
                );
            }
            (clicked, checked)
        };
        // Status column area: whole row toggles, checkbox untouched.
        assert_eq!(click(egui::pos2(700.0, 17.0)), (true, false));
        // Checkbox itself: only the checkbox toggles.
        assert_eq!(click(egui::pos2(35.0, 17.0)), (false, true));
    }
    #[test]
    fn imported_rows_show_rough_reimport_estimate_not_unknown() {
        let info = RowInfo::from_state(
            Some(SectionState::new(SectionStatus::Imported, 1024)),
            (0.0, 0.0, true),
            false,
        );
        assert_eq!(info.time, "~1min");
        assert!(!info.size.contains("Unknown"));
        let ctx = egui::Context::default();
        let mut widths = Vec::new();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 200.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for info in [
                        RowInfo::new("Imported", "~1min".into(), "4.1 GB".into()),
                        RowInfo::new("Failed Import", "~10-20min".into(), "~3.5-4.7GB".into()),
                    ] {
                        widths.push(row_widths(ui, &info, 1000.0, 200.0));
                    }
                });
            },
        );
        assert_eq!(widths[0], widths[1]);
    }
    #[test]
    fn snapshot_counts_modular_artifacts_without_views() {
        let root =
            std::env::temp_dir().join(format!("atlas-manager-artifacts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let grid = root.join("map-artifacts/palette");
        std::fs::create_dir_all(&grid).unwrap();
        std::fs::write(grid.join("biomes.bin"), [0u8; 16]).unwrap();
        let view = root.join("map-artifacts/views/full-1m--full-1m");
        std::fs::create_dir_all(&view).unwrap();
        std::fs::write(view.join("biomes.bin"), [0u8; 16]).unwrap();
        let snapshot = Snapshot::read(atlas_core::Game::Subnautica, &root);
        assert_eq!(snapshot.status("map"), (1, 16));
        assert_eq!(snapshot.status("all").1, 16);
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn all_default_sections_delete_keeps_unfinished_and_mesh_depth() {
        let game = atlas_core::Game::Subnautica;
        // Sections: defaults only, no Unfinished member.
        let members = member_section_keys(game, "all");
        assert!(!members.is_empty());
        for key in UNFINISHED_KEYS {
            assert!(!members.iter().any(|member| member == key), "{key}");
        }
        assert_eq!(members.len(), default_setup_sections(game).len());
        // Artifacts: ordinary map artifacts only; Mesh Depth
        // belongs to the Unfinished row.
        let root =
            std::env::temp_dir().join(format!("atlas-manager-delete-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in [
            "map-artifacts/grids/full-1m",
            "map-artifacts/meshes/full-1m",
            "map-artifacts/mappings/full-1m",
            "map-artifacts/palette",
            "map-artifacts/mesh-depth/full-1m--full-1m",
        ] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("data.bin"), [0u8; 4]).unwrap();
        }
        let kinds: Vec<String> = delete_artifacts(&root, "all")
            .iter()
            .map(|artifact| artifact.kind.clone())
            .collect();
        assert!(!kinds.iter().any(|kind| kind == "mesh-depth"), "{kinds:?}");
        assert_eq!(kinds.len(), 4, "{kinds:?}");
        let unfinished_kinds: Vec<String> = delete_artifacts(&root, "unfinished")
            .iter()
            .map(|artifact| artifact.kind.clone())
            .collect();
        assert_eq!(unfinished_kinds, ["mesh-depth"]);
        // Button visibility follows the same scope: with only
        // Mesh Depth present the All row count is zero (no
        // Delete button), while Unfinished still counts it.
        let only_depth = root.join("only-depth");
        let depth = only_depth.join("map-artifacts/mesh-depth/full-1m--full-1m");
        std::fs::create_dir_all(&depth).unwrap();
        std::fs::write(depth.join("data.bin"), [0u8; 4]).unwrap();
        let snapshot = Snapshot::read(game, &only_depth);
        assert_eq!(snapshot.status("all"), (0, 0));
        assert_eq!(snapshot.status("unfinished").0, 1);
        // Failure clearing keeps Unfinished/Mesh Depth records.
        let cleared = delete_failure_keys(
            game,
            "all",
            [
                "recipes".to_owned(),
                "alien-arch-links".to_owned(),
                "map-artifact:grid:full-1m".to_owned(),
                "map-artifact:mesh-depth:full-1m:full-1m".to_owned(),
            ],
        );
        assert!(cleared.iter().any(|key| key == "recipes"));
        assert!(cleared.iter().any(|key| key == "map-artifact:grid:full-1m"));
        assert!(!cleared.iter().any(|key| key == "alien-arch-links"));
        assert!(
            !cleared
                .iter()
                .any(|key| key.starts_with("map-artifact:mesh-depth:"))
        );
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn tools_entire_section_key_imports_ordinary_planning_parts() {
        // Fragment Models are Unfinished, excluded from Tools and
        // selected through the Unfinished entire-section key.
        assert_eq!(group_key("Tools"), "tools");
        assert_eq!(
            section_option_keys(atlas_core::Game::Subnautica, "tools"),
            [
                "blueprint-rules",
                "command-rules",
                "food-rules",
                "fuel-power-rules",
                "garden-rules",
                "renewable-rules",
                "scanner-rules",
                "temperature-rules",
                "tools",
            ]
        );
        assert_eq!(
            section_option_keys(atlas_core::Game::Subnautica, "unfinished"),
            [
                "alien-arch-links",
                "aurora-models",
                "base-models",
                "brine-pools",
                "fragment-models",
                "object-models",
                "unfinished",
            ]
        );
        assert_eq!(
            section_option_keys(atlas_core::Game::Subnautica, "map-objects"),
            [
                "item-data",
                "map-objects",
                "pda-signal-icons",
                "save-floorplans",
                "sites",
                "world",
            ]
        );
        assert_eq!(
            section_option_keys(atlas_core::Game::Subnautica, "map-overlays"),
            [
                "aurora-hazards",
                "aurora-shape",
                "lifepod",
                "map-overlays",
                "sea-treader",
                "vehicle-bay"
            ]
        );
        // Below Zero overlays are unsupported and drop out.
        assert_eq!(
            section_option_keys(atlas_core::Game::BelowZero, "map-overlays"),
            ["map-overlays"]
        );
        let owned = owned_for(atlas_core::Game::Subnautica, "tools");
        for file in ["blueprint-rules.json", "commands.json", "food-rules.json"] {
            assert!(
                owned.iter().any(|name| name == file),
                "{file} not owned by tools"
            );
        }
        assert!(!owned.iter().any(|name| name == "fragment-models"));
    }
    #[test]
    fn legacy_aliases_drop_and_exact_keys_expand() {
        let game = atlas_core::Game::Subnautica;
        // Legacy aliases are dropped, never expanded.
        let expanded = expand_setup_sections(
            game,
            [
                "encyclopedia-details".into(),
                "planning".into(),
                "field-guide".into(),
                "world_features".into(),
                "aurora".into(),
                "base-planner".into(),
            ],
        );
        assert!(expanded.is_empty(), "{expanded:?}");
        // Exact registry keys and checkbox ids expand, with
        // registry requires only.
        let expanded = expand_setup_sections(game, ["tools".into(), "icons".into()]);
        for key in ["blueprint-rules", "food-rules", "icons", "recipes"] {
            assert!(expanded.contains(key), "{key}");
        }
        let defaults = default_setup_sections(game);
        for key in UNFINISHED_KEYS {
            assert!(!defaults.contains(key), "{key} defaults on");
        }
        for key in ["world", "item-data", "sites", "lifepod", "aurora-shape"] {
            assert!(defaults.contains(key), "{key} defaults off");
        }
        let below_zero = default_setup_sections(atlas_core::Game::BelowZero);
        assert!(!below_zero.contains("lifepod"));
        assert!(!below_zero.contains("brine-pools"));
        assert!(below_zero.contains("world"));
        // No implicit dependencies: food rules pull in nothing.
        let mut selected = BTreeSet::new();
        toggle_setup_section(&mut selected, game, "food-rules", true);
        assert_eq!(selected, BTreeSet::from(["food-rules".to_owned()]));
        // Registry requires: world pulls sites and item-data.
        toggle_setup_section(&mut selected, game, "world", true);
        for key in ["world", "sites", "item-data"] {
            assert!(selected.contains(key), "{key}");
        }
        toggle_setup_section(&mut selected, game, "sites", false);
        assert!(!selected.contains("world"));
    }
    #[test]
    fn legacy_dataset_reads_stale_never_imported() {
        let root = std::env::temp_dir().join(format!(
            "atlas-manager-legacy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        for name in ["blueprint-rules.json", "food-rules.json", "commands.json"] {
            std::fs::write(root.join(name), b"{\"schema_version\":1}").unwrap();
        }
        let statuses = section_statuses_cached(atlas_core::Game::Subnautica, &root);
        for key in ["blueprint-rules", "food-rules", "command-rules"] {
            assert_eq!(statuses[key].status, SectionStatus::Stale, "{key}");
        }
        assert_eq!(
            statuses["alien-arch-links"].status,
            SectionStatus::NotImported
        );
        let tools = aggregate_state(&statuses, &TOOLS_KEYS).unwrap();
        assert_eq!(tools.status, SectionStatus::Stale);
        let snapshot = Snapshot::read(atlas_core::Game::Subnautica, &root);
        assert_eq!(
            snapshot.statuses["blueprint-rules"].status,
            SectionStatus::Stale
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn builder_catalogue_without_current_floorplans_is_stale() {
        let root = std::env::temp_dir().join(format!(
            "atlas-manager-builder-catalogue-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let folder = root.join("sections/builder-catalogue");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            root.join("manifest.json"),
            br#"{"format_version":2,"game_id":"subnautica","source_fingerprint":"fp"}"#,
        )
        .unwrap();
        let write_catalogue = |document: serde_json::Value| {
            let bytes = serde_json::to_vec(&document).unwrap();
            std::fs::write(folder.join("builder-catalogue.json"), &bytes).unwrap();
            std::fs::write(root.join("builder-catalogue.json"), &bytes).unwrap();
            std::fs::write(
                folder.join("section.json"),
                serde_json::json!({
                    "format_version": 2,
                    "section": "builder-catalogue",
                    "game_id": "subnautica",
                    "code_fingerprint": crate::import_registry::section_code_fingerprint(
                        "builder-catalogue"
                    ),
                    "source_fingerprint": "fp",
                    "bytes": bytes.len(),
                    "completed_unix": 1,
                    "files": [{
                        "path": "builder-catalogue.json",
                        "bytes": bytes.len(),
                        "files": 1,
                        "sha256": crate::import_registry::owned_file_sha256(
                            &folder.join("builder-catalogue.json")
                        )
                    }]
                })
                .to_string(),
            )
            .unwrap();
        };
        let piece = |polygons: serde_json::Value| {
            serde_json::json!({
                "schema_version": 1,
                "floorplan_version": crate::base_planner_rules::FLOORPLAN_VERSION,
                "pieces": [{
                    "tech": "BaseRoom",
                    "name": "Multipurpose room",
                    "builder_group": "BasePieces",
                    "kind": "base_cell",
                    "bounds": [0, -1, 0, 10, 1, 10],
                    "floorplan": {
                        "polygons": polygons,
                        "ports": [],
                        "y_bounds": [-1, 1]
                    }
                }],
                "recipes": []
            })
        };
        write_catalogue(piece(serde_json::json!([])));
        assert_eq!(
            crate::import_registry::section_statuses(
                &root,
                atlas_core::Game::Subnautica
            )["builder-catalogue"]
                .status,
            SectionStatus::Stale
        );
        let mut old = piece(serde_json::json!([{
            "exterior": [[0,0],[10,0],[10,10],[0,10]],
            "holes": []
        }]));
        old["floorplan_version"] = serde_json::json!(1);
        write_catalogue(old);
        assert_eq!(
            crate::import_registry::section_statuses(
                &root,
                atlas_core::Game::Subnautica
            )["builder-catalogue"]
                .status,
            SectionStatus::Stale
        );
        write_catalogue(piece(serde_json::json!([{
            "exterior": [[0,0],[10,0],[10,10],[0,10]],
            "holes": []
        }])));
        assert_eq!(
            crate::import_registry::section_statuses(
                &root,
                atlas_core::Game::Subnautica
            )["builder-catalogue"]
                .status,
            SectionStatus::Imported
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn disconnected_delete_worker_restores_controls_and_reports_the_target() {
        let mut manager = Manager::default();
        let (tx, rx) = mpsc::channel();
        manager.worker = Some(rx);
        manager.worker_key = "recipes".into();
        drop(tx);
        let (key, result) = manager.poll().unwrap();
        assert_eq!(key, "recipes");
        assert!(result.is_err());
        assert!(!manager.is_busy());
        assert!(manager.message.is_some());
    }
    #[test]
    fn status_cache_is_reused_until_invalidated_then_refreshes_in_background() {
        let root = crate::common::unique_test_dir("manager-cache");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("recipes.json"), b"[]").unwrap();
        let ctx = egui::Context::default();
        let mut manager = Manager {
            snapshot: Some(Snapshot::read(atlas_core::Game::Subnautica, &root)),
            ..Default::default()
        };
        assert_eq!(
            manager.cached_status(atlas_core::Game::Subnautica, &root, "recipes"),
            (1, 2)
        );
        std::fs::remove_file(root.join("recipes.json")).unwrap();
        for _ in 0..5 {
            let _ = ctx.run(Default::default(), |ctx| {
                manager.ui(
                    ctx,
                    atlas_core::Game::Subnautica,
                    &root,
                    false,
                    false,
                    &(None, None),
                );
            });
        }
        assert_eq!(
            manager.cached_status(atlas_core::Game::Subnautica, &root, "recipes"),
            (1, 2)
        );
        assert!(
            manager.status_receiver.is_none(),
            "Redraw must not rescan files"
        );
        manager.invalidate();
        manager.refresh_status(&ctx, atlas_core::Game::Subnautica, &root);
        let started = std::time::Instant::now();
        let deadline = started + std::time::Duration::from_secs(30);
        while manager.status_receiver.is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
            manager.refresh_status(&ctx, atlas_core::Game::Subnautica, &root);
        }
        assert!(
            manager.status_receiver.is_none(),
            "manager status for {} did not refresh after {:?}",
            root.display(),
            started.elapsed()
        );
        assert_eq!(
            manager.cached_status(atlas_core::Game::Subnautica, &root, "recipes"),
            (0, 0)
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    #[ignore = "requires an explicitly selected local data folder for timing"]
    fn local_game_data_redraw_timing() {
        let root =
            PathBuf::from(std::env::var_os("ATLAS_MANAGER_DATA").expect("Set ATLAS_MANAGER_DATA"));
        let start = std::time::Instant::now();
        let snapshot = Snapshot::read(atlas_core::Game::Subnautica, &root);
        eprintln!("One-time background inventory: {:?}", start.elapsed());
        let mut manager = Manager {
            snapshot: Some(snapshot),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let render = |manager: &mut Manager| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1450., 930.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    manager.ui(
                        ctx,
                        atlas_core::Game::Subnautica,
                        &root,
                        false,
                        false,
                        &(None, None),
                    );
                },
            )
        };
        render(&mut manager);
        let start = std::time::Instant::now();
        for _ in 0..60 {
            render(&mut manager);
        }
        eprintln!(
            "Cached Import data redraw: {:?} average",
            start.elapsed() / 60
        );
        assert!(manager.status_receiver.is_none());
    }
    #[test]
    fn manager_is_available_without_map_and_shows_delete_confirmation() {
        let root = std::env::temp_dir().join(format!("atlas-manager-ui-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("recipes.json"), b"[]").unwrap();
        let mut manager = Manager::default();
        let ctx = egui::Context::default();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 1800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                assert!(
                    manager
                        .ui(
                            ctx,
                            atlas_core::Game::Subnautica,
                            &root,
                            false,
                            false,
                            &(None, None)
                        )
                        .is_none()
                );
            },
        );
        // Every section/group is collapsed by default in a fresh
        // state: headers stay visible, child rows stay hidden.
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="Crafting"))
        );
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="Expand All"))
        );
        let shown = |label: &str| {
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label))
        };
        assert!(shown("Map Features"));
        assert!(shown("Map Terrain"));
        assert!(shown("Tools"));
        assert!(shown("Encyclopedia"));
        assert!(shown("Events"));
        assert!(!shown("Map Objects"));
        assert!(!shown("Map Overlays"));
        assert!(!shown("Texture Palette"));
        assert!(!shown("Blueprints"));
        assert!(!shown("Recipes"));
        assert!(!shown("Precursor Arch Links"));
        assert!(!shown("Brine Pools"));
        manager.confirm = Some(("recipes".into(), "Recipes".into()));
        let _ = ctx.run(Default::default(), |ctx| {
            manager.ui(
                ctx,
                atlas_core::Game::Subnautica,
                &root,
                false,
                false,
                &(None, None),
            );
        });
        let output = ctx.run(Default::default(), |ctx| {
            manager.ui(
                ctx,
                atlas_core::Game::Subnautica,
                &root,
                false,
                false,
                &(None, None),
            );
        });
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="Delete Data"))
        );
        assert!(root.join("recipes.json").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn import_rows_span_the_tab_width_on_one_line() {
        // Regression: rows sat in a narrow left column with labels
        // and statuses wrapping to two lines and the rest of the tab
        // empty. At a typical window width the label and status fit
        // on one line and the Delete buttons reach the right edge.
        let root = std::env::temp_dir().join(format!("atlas-manager-wide-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("recipes.json"), b"[]").unwrap();
        let mut manager = Manager {
            snapshot: Some(Snapshot::read(atlas_core::Game::Subnautica, &root)),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1450.0, 930.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    manager.ui(
                        ctx,
                        atlas_core::Game::Subnautica,
                        &root,
                        false,
                        false,
                        &(None, None),
                    );
                },
            ));
        }
        let texts: Vec<_> = output
            .unwrap()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    text.pos,
                    text.galley.size(),
                    text.galley.rows.len(),
                )),
                _ => None,
            })
            .collect();
        let find = |wanted: &str| {
            texts
                .iter()
                .find(|(text, ..)| text == wanted)
                .unwrap_or_else(|| panic!("{wanted:?} not rendered: {texts:?}"))
        };
        // The "All Default Sections" status is a single line starting well
        // past the old narrow label column.
        let partial = texts
            .iter()
            .find(|(text, ..)| text.starts_with("Out of Date"))
            .expect("stale status rendered");
        assert_eq!(partial.3, 1, "status wrapped: {:?}", partial.0);
        assert!(
            partial.1.x > 400.0,
            "status starts at {} in a 1450px tab",
            partial.1.x
        );
        // A group header fits on one line too. Every group is
        // collapsed by default, so child rows stay hidden.
        assert_eq!(find("Crafting").3, 1);
        assert!(!texts.iter().any(|(text, ..)| text == "Blueprints"));
        assert!(
            !texts
                .iter()
                .any(|(text, ..)| text == "Wreck, Lifepod and Prop Models")
        );
        // Delete buttons are pinned to the right edge of the tab, not
        // stranded beside a narrow column.
        let delete_right = texts
            .iter()
            .filter(|(text, ..)| text == "Delete…")
            .map(|(_, pos, size, _)| pos.x + size.x)
            .fold(0.0_f32, f32::max);
        assert!(
            delete_right > 1300.0,
            "rightmost Delete text ends at {delete_right} in a 1450px tab"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn empty_section_shells_are_not_present() {
        let root = std::env::temp_dir().join(format!(
            "atlas-manager-empty-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("encyclopedia-images")).unwrap();
        std::fs::write(root.join("encyclopedia.json"), b"").unwrap();
        std::fs::write(root.join("recipes.json"), b"[]").unwrap();
        let snapshot = Snapshot::read(atlas_core::Game::Subnautica, &root);
        // No v2 manifest: flat files are Stale, empty shells are
        // not present at all.
        assert_eq!(
            snapshot.statuses["encyclopedia-entries"].status,
            SectionStatus::Stale
        );
        assert_eq!(
            snapshot.statuses["encyclopedia-images"].status,
            SectionStatus::NotImported
        );
        assert_eq!(snapshot.status("recipes"), (1, 2));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn map_sections_require_restart_and_media_sections_do_not() {
        assert!(affects_map("world"));
        assert!(affects_map("aurora-shape"));
        assert!(affects_map("map"));
        assert!(affects_map("all"));
        assert!(!affects_map("audio"));
        assert!(!affects_map("icons"));
        assert!(!affects_map("terrain"));
    }
}
