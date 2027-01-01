//! Modular Map controls shared by full setup and Import Data:
//! Map Objects, Map Overlays and Texture Palette rows above a table
//! whose rows are terrain sources and whose columns are Terrain
//! Grid, Terrain Mesh and Texture Mapping. Scanner Terrain mapping is
//! disabled entirely; Mesh Depth is one Unfinished row. Artifact
//! storage and verification live in `atlas_core::map_artifacts`.
use crate::ui_polish::HoverTextOnce as _;
use atlas_core::map_artifacts::{self, ArtifactKind, ArtifactRef, Selection, Statuses};
use eframe::egui;
use std::path::Path;

pub use atlas_core::map_artifacts::OptionRecord;

/// One map artifact job: import, reimport, delete or Mesh Depth
/// generate for a set of artifacts. Prerequisites and dependent
/// regeneration are planned from verified statuses when the job
/// starts and again in the runner, so a queued background job stays bound
/// to its own game and data root.
#[derive(Clone, Debug)]
pub struct Request {
    pub background: bool,
    /// `import`, `reimport`, `delete` or `generate`.
    pub action: String,
    pub artifacts: Vec<ArtifactRef>,
    /// Regenerate existing dependents (mapping/Mesh Depth after a
    /// mesh reimport) instead of leaving them stale.
    pub regenerate_dependents: bool,
}

impl Request {
    pub fn new(action: &str, artifacts: Vec<ArtifactRef>) -> Self {
        Self {
            background: false,
            action: action.to_owned(),
            artifacts,
            regenerate_dependents: true,
        }
    }
    pub fn is_delete(&self) -> bool {
        self.action == "delete"
    }
    /// First artifact id, for job titles and reload routing.
    pub fn primary_id(&self) -> String {
        self.artifacts
            .first()
            .map(|artifact| artifact.id.clone())
            .unwrap_or_else(|| "all".to_owned())
    }
    pub fn title(&self) -> String {
        if self.artifacts.len() == 1 {
            self.artifacts[0].label()
        } else {
            format!("{} Map Data Items", self.artifacts.len())
        }
    }
}

/// Map options for one named game. Background jobs must use their
/// own game's options, never the active game's: Below Zero has no
/// Scanner Terrain artifacts.
pub fn options_for(game: crate::game_profile::Game) -> Vec<OptionRecord> {
    map_artifacts::mesh_options(game)
}

/// Artifacts the Map and All rows route to. Reimport replaces the
/// artifacts actually present; setup defaults are only a fresh
/// fallback when none exist. Mesh Depth belongs to All, not Map.
pub fn section_artifacts(
    key: &str,
    game: crate::game_profile::Game,
    statuses: &Statuses,
    full: bool,
    resolution: u32,
) -> Vec<ArtifactRef> {
    let present: Vec<ArtifactRef> = statuses
        .all()
        .into_iter()
        .filter(|status| status.present)
        .filter(|status| match key {
            "all" => true,
            // Map Features owns Texture Palette only; terrain
            // artifacts are imported from Map Terrain.
            "map" => status.artifact.kind == ArtifactKind::Palette,
            _ => status.artifact.kind != ArtifactKind::MeshDepth,
        })
        .map(|status| status.artifact.clone())
        .collect();
    if !present.is_empty() {
        return present;
    }
    if key == "all" {
        return map_artifacts::fresh_default_artifacts(game);
    }
    if key == "map" {
        return vec![ArtifactRef::palette()];
    }
    let detail = match resolution {
        1024 => "4m",
        4096 => "1m",
        _ => "2m",
    };
    let id = format!("{}-{detail}", if full { "full" } else { "mini2" });
    vec![
        ArtifactRef::grid(&id),
        ArtifactRef::mesh(&id),
        ArtifactRef::palette(),
        ArtifactRef::mapping(&id),
    ]
}

/// Verified statuses from the metadata-stamped cache in
/// `atlas_core::map_artifacts`: full verification (index parsing,
/// palette PNG hashing) runs once, then only in the background
/// when artifact/failure metadata changes, never synchronously
/// every second on the UI thread.
pub fn cached_statuses(ui: &egui::Ui, game: crate::game_profile::Game, root: &Path) -> Statuses {
    let (statuses, refreshing) = map_artifacts::statuses_cached(game, root);
    if refreshing {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
    statuses
}

/// Whether Import Data map jobs queue in the background. Shared
/// through egui temp data so the header checkbox, bulk controls
/// and row actions all read the same flag.
pub fn background_enabled(ui: &egui::Ui) -> bool {
    ui.ctx()
        .data_mut(|data| data.get_temp::<bool>(egui::Id::new("map-import-background")))
        .unwrap_or(false)
}

pub fn set_background_enabled(ui: &egui::Ui, enabled: bool) {
    ui.ctx()
        .data_mut(|data| data.insert_temp(egui::Id::new("map-import-background"), enabled));
}

/// Confirmation estimate for a plan: registry-driven, Unknown
/// when unmeasured. Only missing prerequisites and
/// requested/regenerated parts count; an import of an already
/// ready artifact estimates nothing for it, and Mesh Depth
/// counts only when explicitly requested.
/// Returns (bytes, seconds, any_unknown).
pub fn plan_estimate(
    game: crate::game_profile::Game,
    plan: &map_artifacts::ImportPlan,
    statuses: &Statuses,
    action: &str,
    mesh_depth_resolution: usize,
) -> (f64, f64, bool) {
    if action == "delete" {
        return (0.0, 0.0, false);
    }
    let mut artifacts: Vec<ArtifactRef> = Vec::new();
    for artifact in &plan.prerequisites {
        artifacts.push(artifact.clone());
    }
    for artifact in plan.requested.iter().chain(&plan.regenerate) {
        if artifact.kind == ArtifactKind::MeshDepth && !plan.requested.contains(artifact) {
            continue;
        }
        if action == "import" && statuses.ready(artifact) {
            continue;
        }
        if !artifacts.contains(artifact) {
            artifacts.push(artifact.clone());
        }
    }
    let selections = plan_selections_from_artifacts(&artifacts);
    crate::estimates::aggregate_for_with_resolution(
        game,
        &[],
        &selections,
        &Default::default(),
        mesh_depth_resolution,
    )
}

/// Artifact selections a plan estimate charges for (missing
/// prerequisites + requested/regenerated, ready ones excluded).
pub(crate) fn plan_selections(
    plan: &map_artifacts::ImportPlan,
    statuses: &Statuses,
    action: &str,
) -> Vec<crate::import_registry::ArtifactSelection> {
    if action == "delete" {
        return Vec::new();
    }
    let mut artifacts: Vec<ArtifactRef> = plan.prerequisites.clone();
    for artifact in plan.requested.iter().chain(&plan.regenerate) {
        if artifact.kind == ArtifactKind::MeshDepth && !plan.requested.contains(artifact) {
            continue;
        }
        if action == "import" && statuses.ready(artifact) {
            continue;
        }
        if !artifacts.contains(artifact) {
            artifacts.push(artifact.clone());
        }
    }
    plan_selections_from_artifacts(&artifacts)
}

fn plan_selections_from_artifacts(
    artifacts: &[ArtifactRef],
) -> Vec<crate::import_registry::ArtifactSelection> {
    artifacts.iter().map(artifact_selection).collect()
}

pub(crate) fn artifact_selection(
    artifact: &ArtifactRef,
) -> crate::import_registry::ArtifactSelection {
    use crate::import_registry::ArtifactSelection;
    match artifact.kind {
        ArtifactKind::Grid => ArtifactSelection::new("grids", &artifact.id),
        ArtifactKind::Mesh => ArtifactSelection::new("mesh", &artifact.id),
        ArtifactKind::Palette => ArtifactSelection::new("palette", "palette"),
        ArtifactKind::Mapping => ArtifactSelection::new("mapping", &artifact.id),
        // A missing grid stays missing so selection expansion
        // fails with a clear "requires a Terrain Grid" error,
        // never a "none" grid id reaching a path or failure key.
        ArtifactKind::MeshDepth => crate::import_registry::ArtifactSelection {
            kind: "mesh-depth".into(),
            id: artifact.id.clone(),
            grid_id: artifact.grid_id.clone(),
        },
    }
}

/// Short delete-confirmation lines naming prerequisites, regeneration
/// and affected dependents. No explainer paragraphs.
pub fn plan_lines(plan: &map_artifacts::ImportPlan, action: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let verb = match action {
        "delete" => "Delete",
        "reimport" => "Reimport",
        "generate" => "Generate",
        _ => "Import",
    };
    for artifact in &plan.requested {
        lines.push(format!("{verb}: {}", artifact.label()));
    }
    for artifact in &plan.prerequisites {
        lines.push(format!("Also Required: {}", artifact.label()));
    }
    for artifact in &plan.regenerate {
        if artifact.kind == ArtifactKind::MeshDepth && !plan.requested.contains(artifact) {
            lines.push(format!("Becomes Unavailable: {}", artifact.label()));
        } else {
            lines.push(format!("Regenerate: {}", artifact.label()));
        }
    }
    for artifact in &plan.affected {
        lines.push(format!("Becomes Unavailable: {}", artifact.label()));
    }
    lines
}

/// Apply one selection toggle with its dependency rules.
pub fn apply_selection_change(selection: &mut Selection, artifact: &ArtifactRef, checked: bool) {
    match artifact.kind {
        ArtifactKind::Grid => {
            if checked {
                selection.grids.insert(artifact.id.clone());
            } else {
                selection.grids.remove(&artifact.id);
            }
        }
        ArtifactKind::Mesh => {
            if checked {
                selection.meshes.insert(artifact.id.clone());
            } else {
                selection.meshes.remove(&artifact.id);
                selection.mappings.remove(&artifact.id);
                selection.mesh_depth.remove(&artifact.id);
            }
        }
        ArtifactKind::Palette => {
            selection.palette = checked;
            if !checked {
                selection.mappings.clear();
            }
        }
        ArtifactKind::Mapping => {
            // Scanner Terrain mapping is disabled entirely; only Full
            // Terrain meshes carry a texture mapping.
            if map_artifacts::option(&artifact.id).is_some_and(|option| option.source == "mini2") {
                selection.mappings.remove(&artifact.id);
                return;
            }
            if checked {
                // Mapping requires the shared palette (Map
                // Textures) and its exact mesh.
                selection.mappings.insert(artifact.id.clone());
                selection.meshes.insert(artifact.id.clone());
                selection.palette = true;
            } else {
                selection.mappings.remove(&artifact.id);
            }
        }
        ArtifactKind::MeshDepth => {
            if checked {
                selection.mesh_depth.insert(artifact.id.clone());
                selection.meshes.insert(artifact.id.clone());
                if selection.grids.is_empty()
                    && let Some(grid) = map_artifacts::grid_id_for(&artifact.id)
                {
                    selection.grids.insert(grid);
                }
            } else {
                selection.mesh_depth.remove(&artifact.id);
            }
        }
    }
}

/// One source row in the Map Data table, built from the authored
/// artifact catalogue so added sources/details appear without a
/// second hard-coded list.
struct SourceRow {
    label: &'static str,
    grids: Vec<OptionRecord>,
    meshes: Vec<OptionRecord>,
}

fn source_rows(game: crate::game_profile::Game) -> Vec<SourceRow> {
    let mut sources: Vec<String> = Vec::new();
    for option in map_artifacts::mesh_options(game) {
        if !sources.contains(&option.source) {
            sources.push(option.source.clone());
        }
    }
    sources
        .into_iter()
        .filter_map(|source| {
            let meshes: Vec<_> = map_artifacts::mesh_options(game)
                .into_iter()
                .filter(|option| option.source == source)
                .collect();
            let grids: Vec<_> = map_artifacts::grid_options(game)
                .into_iter()
                .filter(|option| option.source == source)
                .collect();
            let label = meshes.first().map(map_artifacts::source_label)?;
            Some(SourceRow {
                label,
                grids,
                meshes,
            })
        })
        .collect()
}

impl SourceRow {
    fn options(&self, column: MapColumn) -> &[OptionRecord] {
        match column {
            MapColumn::Grids => &self.grids,
            MapColumn::Mesh | MapColumn::Mapping => &self.meshes,
        }
    }
    fn detail_count(&self, columns: &[MapColumn]) -> usize {
        columns
            .iter()
            .map(|column| self.options(*column).len())
            .max()
            .unwrap_or(0)
    }
    /// Artifact ids by structural detail row and column. Empty
    /// cells preserve alignment where a column has no detail.
    #[cfg(test)]
    fn detail_row_ids(&self, columns: &[MapColumn]) -> Vec<Vec<Option<String>>> {
        (0..self.detail_count(columns))
            .map(|detail| {
                columns
                    .iter()
                    .map(|column| {
                        self.options(*column)
                            .get(detail)
                            .map(|option| option.id.clone())
                    })
                    .collect()
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MapColumn {
    Grids,
    Mesh,
    Mapping,
}

impl MapColumn {
    fn label(self) -> &'static str {
        match self {
            Self::Grids => "Terrain Grid",
            Self::Mesh => "Terrain Mesh",
            Self::Mapping => "Texture Mapping",
        }
    }
}

fn map_columns() -> Vec<MapColumn> {
    vec![MapColumn::Grids, MapColumn::Mesh, MapColumn::Mapping]
}

/// Whether a mapping cell is offered: Scanner Terrain mapping is disabled
/// entirely, Full Terrain mapping requires Texture Palette plus the
/// exact mesh.
fn mapping_enabled(option: &OptionRecord) -> bool {
    option.source != "mini2"
}

/// Status, Time and Size for one artifact. Actual size when
/// present, rough estimate otherwise.
pub fn artifact_info(
    game: crate::game_profile::Game,
    artifact: &ArtifactRef,
    statuses: Option<&Statuses>,
    mesh_depth_resolution: usize,
) -> crate::data_manager::RowInfo {
    let status = statuses.and_then(|statuses| statuses.get(artifact));
    let state = status.and_then(|status| {
        if status.failed {
            Some(crate::data_manager::SectionState::new(
                crate::data_manager::SectionStatus::FailedImport,
                status.bytes,
            ))
        } else if status.ready {
            Some(crate::data_manager::SectionState::new(
                crate::data_manager::SectionStatus::Imported,
                status.bytes,
            ))
        } else if status.present {
            Some(crate::data_manager::SectionState::new(
                crate::data_manager::SectionStatus::Partial,
                status.bytes,
            ))
        } else {
            None
        }
    });
    let estimate = crate::estimates::aggregate_for_with_resolution(
        game,
        &[],
        &[artifact_selection(artifact)],
        &Default::default(),
        mesh_depth_resolution,
    );
    crate::data_manager::RowInfo::from_state(state, estimate, false)
}

/// Aggregate Status, Time and Size over artifacts: Failed if any
/// failed, Imported only when all are ready, Partial when some
/// data is present. Size is actual when present, else the summed
/// estimate; time is the slowest estimate.
pub fn artifacts_info(
    game: crate::game_profile::Game,
    artifacts: &[ArtifactRef],
    statuses: Option<&Statuses>,
    mesh_depth_resolution: usize,
) -> crate::data_manager::RowInfo {
    let mut bytes = 0u64;
    let mut estimate_bytes = 0.0;
    let mut estimate_seconds = 0.0_f64;
    let unknown = false;
    let mut present = 0usize;
    let mut ready = 0usize;
    let mut failed = false;
    for artifact in artifacts {
        let status = statuses.and_then(|statuses| statuses.get(artifact));
        if let Some(status) = status {
            failed |= status.failed;
            if status.present {
                present += 1;
                bytes += status.bytes;
            }
            if status.ready {
                ready += 1;
            }
        }
        let (part_bytes, part_seconds, _) = crate::estimates::aggregate_for_with_resolution(
            game,
            &[],
            &[artifact_selection(artifact)],
            &Default::default(),
            mesh_depth_resolution,
        );
        estimate_bytes += part_bytes;
        estimate_seconds = estimate_seconds.max(part_seconds);
    }
    let state = if failed {
        Some(crate::data_manager::SectionState::new(
            crate::data_manager::SectionStatus::FailedImport,
            bytes,
        ))
    } else if present == 0 {
        None
    } else if ready == artifacts.len() && !artifacts.is_empty() {
        Some(crate::data_manager::SectionState::new(
            crate::data_manager::SectionStatus::Imported,
            bytes,
        ))
    } else {
        Some(crate::data_manager::SectionState::new(
            crate::data_manager::SectionStatus::Partial,
            bytes,
        ))
    };
    crate::data_manager::RowInfo::from_state(
        state,
        (estimate_bytes, estimate_seconds, unknown),
        false,
    )
}

/// Column widths for the table. Narrow widths compress every
/// column proportionally instead of stacking whole columns, so a
/// detail remains one structural row across Grid, Mesh and
/// Mapping at every width, with no horizontal scrollbar.
fn sources_label_width(ui: &egui::Ui) -> f32 {
    ["Source", "Scanner Terrain", "Full Terrain"]
        .iter()
        .map(|label| crate::ui_polish::text_width(ui, label))
        .fold(0.0_f32, f32::max)
        + crate::ui_polish::SPACE_SM
}

fn table_widths(ui: &egui::Ui, columns: &[MapColumn]) -> Vec<f32> {
    let available = ui.available_width().max(0.0);
    let spacing = ui.spacing().item_spacing.x * columns.len() as f32;
    let source_width = sources_label_width(ui).min(available);
    let remaining = (available - source_width - spacing).max(0.0);
    let mut widths = vec![source_width];
    widths.extend(columns.iter().map(|_| remaining / columns.len() as f32));
    widths
}

fn compact_row_height(ui: &egui::Ui) -> f32 {
    (crate::ui_polish::row_height(ui) * 0.92).max(26.0)
}

/// Render the shared terrain table as structural detail rows:
/// one horizontal row per detail index, with Grid, Mesh and
/// Mapping cells for that exact size. Scanner Terrain shows Grid and Mesh
/// 4/2/1 with Mapping disabled; Full Terrain shows Grid 4/2/1
/// and Mesh/Mapping 4/2/1/1/2/1/3/1/4, empty Grid cells keeping
/// alignment. Below Zero has only the Full Terrain source.
fn map_data_table(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    panel: bool,
    mut cell: impl FnMut(&mut egui::Ui, MapColumn, &SourceRow, usize),
) {
    let columns = map_columns();
    let sources = source_rows(game);
    let widths = table_widths(ui, &columns);
    let row_height = compact_row_height(ui);
    // Import Data cells carry action buttons below the detail
    // line when the column is too narrow for one line.
    let detail_height = if panel && widths[1] < 520.0 {
        row_height * 2.0 + crate::ui_polish::SPACE_SM
    } else {
        row_height
    };
    ui.horizontal(|ui| {
        for (index, width) in widths.iter().enumerate() {
            ui.allocate_ui_with_layout(
                egui::vec2(*width, row_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(*width);
                    if index == 0 {
                        ui.strong("Source");
                    } else {
                        ui.strong(columns[index - 1].label());
                    }
                },
            );
        }
    });
    ui.separator();
    for (source_index, source) in sources.iter().enumerate() {
        if source_index > 0 {
            ui.separator();
        }
        for detail in 0..source.detail_count(&columns) {
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(widths[0], detail_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(widths[0]);
                        if detail == 0 {
                            ui.strong(source.label);
                        }
                    },
                );
                for (index, column) in columns.iter().enumerate() {
                    let width = widths[index + 1];
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, detail_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width);
                            cell(ui, *column, source, detail);
                        },
                    );
                }
            });
        }
    }
}

/// Mini Status/Time/Size columns inside one table cell, after
/// the detail label or checkbox. Widths compress with the cell.
fn cell_info(ui: &mut egui::Ui, info: &crate::data_manager::RowInfo) {
    let available = ui.available_width().max(0.0);
    let gap = crate::ui_polish::SPACE_SM;
    let content =
        |value: &str| crate::ui_polish::text_width(ui, value) + crate::ui_polish::SPACE_XS;
    // Same exact columns in every terrain cell.
    let mut status_width = content("Failed Import");
    let mut time_width = content("~10-20min");
    let mut size_width = content("~3.5-4.7GB");
    let needed = status_width + time_width + size_width + gap * 3.0;
    if needed > available && needed > 0.0 {
        let scale = (available / needed).clamp(0.35, 1.0);
        status_width *= scale;
        time_width *= scale;
        size_width *= scale;
    }
    for (width, text, color) in [
        (status_width, &info.status, info.status_color),
        (time_width, &info.time, crate::ui_polish::MUTED()),
        (size_width, &info.size, crate::ui_polish::MUTED()),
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
                    text,
                );
            },
        );
    }
}

fn selection_detail_row(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    artifact: &ArtifactRef,
    label: &str,
    checked: bool,
    statuses: Option<&Statuses>,
    mesh_depth_resolution: usize,
) -> Option<bool> {
    let mut value = checked;
    let mut changed = false;
    let info = artifact_info(game, artifact, statuses, mesh_depth_resolution);
    let label_width = (crate::ui_polish::text_width(ui, label)
        + crate::ui_polish::row_height(ui)
        + crate::ui_polish::SPACE_SM)
        .min(ui.available_width().max(24.0));
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(
            egui::vec2(label_width, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(label_width);
                changed = crate::ui_polish::checkbox_row_compact(ui, &mut value, label).changed();
            },
        );
        cell_info(ui, &info);
    });
    changed.then_some(value)
}

/// Setup terrain table. Returns (changed, added_grid_or_mesh):
/// checking a grid or mesh auto-selects Map Overlays and seeds
/// Map Objects in the caller; checking a mapping auto-checks
/// Texture Palette and its exact mesh here.
pub fn selection_table(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    statuses: Option<&Statuses>,
    selection: &mut Selection,
    mesh_depth_resolution: usize,
) -> (bool, bool) {
    let mut changed = false;
    let mut added = false;
    map_data_table(ui, game, false, |ui, column, source, detail| match column {
        MapColumn::Grids => {
            if let Some(option) = source.grids.get(detail) {
                let artifact = ArtifactRef::grid(&option.id);
                let label = map_artifacts::grid_cell_label(option);
                let checked = selection.grids.contains(&option.id);
                if let Some(value) = selection_detail_row(
                    ui,
                    game,
                    &artifact,
                    &label,
                    checked,
                    statuses,
                    mesh_depth_resolution,
                ) {
                    apply_selection_change(selection, &artifact, value);
                    changed = true;
                    added |= value;
                }
            }
        }
        MapColumn::Mesh => {
            if let Some(option) = source.meshes.get(detail) {
                let artifact = ArtifactRef::mesh(&option.id);
                let label = map_artifacts::detail_label(option);
                let checked = selection.meshes.contains(&option.id);
                if let Some(value) = selection_detail_row(
                    ui,
                    game,
                    &artifact,
                    &label,
                    checked,
                    statuses,
                    mesh_depth_resolution,
                ) {
                    apply_selection_change(selection, &artifact, value);
                    changed = true;
                    added |= value;
                }
            }
        }
        MapColumn::Mapping => {
            if let Some(option) = source.meshes.get(detail) {
                if !mapping_enabled(option) {
                    ui.add_enabled_ui(false, |ui| {
                        ui.label("Disabled");
                    });
                    return;
                }
                let artifact = ArtifactRef::mapping(&option.id);
                let label = map_artifacts::detail_label(option);
                let checked = selection.mappings.contains(&option.id);
                if let Some(value) = selection_detail_row(
                    ui,
                    game,
                    &artifact,
                    &label,
                    checked,
                    statuses,
                    mesh_depth_resolution,
                ) {
                    apply_selection_change(selection, &artifact, value);
                    changed = true;
                    // Mapping auto-checks its exact mesh, which
                    // seeds objects and overlays like a mesh.
                    added |= value;
                }
            }
        }
    });
    (changed, added)
}

fn action_buttons(
    ui: &mut egui::Ui,
    busy: bool,
    ready: bool,
    present: bool,
    generate: bool,
) -> Option<&'static str> {
    let mut action = None;
    let import_label = if generate {
        if ready { "Regenerate" } else { "Generate" }
    } else if ready {
        "Reimport"
    } else {
        "Import"
    };
    let row_height = crate::ui_polish::row_height(ui);
    let import_width = crate::ui_polish::button_width(ui, "Regenerate");
    let delete_width = crate::ui_polish::button_width(ui, "Delete…");
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = crate::ui_polish::SPACE_SM;
        let import = ui.add_enabled(
            !busy,
            egui::Button::new(import_label).min_size(egui::vec2(import_width, row_height)),
        );
        if busy {
            import.disabled_hover_text_once("Wait for the current import to finish.");
        } else if import.clicked() {
            action = Some(if generate {
                "generate"
            } else if ready {
                "reimport"
            } else {
                "import"
            });
        }
        if present {
            let delete = ui.add_enabled(
                !busy,
                crate::ui_polish::danger_button("Delete…")
                    .min_size(egui::vec2(delete_width, row_height)),
            );
            if busy {
                delete.disabled_hover_text_once("Wait for the current import to finish.");
            } else if delete.clicked() {
                action = Some("delete");
            }
        } else {
            ui.allocate_exact_size(egui::vec2(delete_width, row_height), egui::Sense::hover());
        }
    });
    action
}

fn panel_detail_row(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    artifact: &ArtifactRef,
    label: &str,
    statuses: &Statuses,
    busy: bool,
    request: &mut Option<Request>,
) {
    let status = statuses.get(artifact);
    let ready = status.is_some_and(|status| status.ready);
    let present = status.is_some_and(|status| status.present);
    let info = artifact_info(
        game,
        artifact,
        Some(statuses),
        crate::mesh_depth::DEFAULT_RESOLUTION,
    );
    let label_width = (crate::ui_polish::text_width(ui, label) + crate::ui_polish::SPACE_SM)
        .min(ui.available_width().max(24.0));
    let one_line = ui.available_width() >= 760.0;
    let mut buttons = |ui: &mut egui::Ui| {
        if let Some(action) = action_buttons(ui, busy, ready, present, false)
            && request.is_none()
        {
            *request = Some(Request::new(action, vec![artifact.clone()]));
        }
    };
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(
            egui::vec2(label_width, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(label_width);
                crate::ui_polish::list_label(ui, label_width, egui::RichText::new(label), label);
            },
        );
        cell_info(ui, &info);
        if one_line {
            ui.add_space(crate::ui_polish::SPACE_SM);
            buttons(ui);
        }
    });
    if !one_line {
        ui.horizontal(|ui| buttons(ui));
    }
}

/// Texture Palette row for Import Data: the shared palette, with
/// Status, Time and Size columns and immediate actions. Palette
/// alone is unknown; reimporting it regenerates mappings, never
/// Mesh Depth silently.
pub fn textures_row(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    root: &Path,
    busy: bool,
    trailing: f32,
) -> Option<Request> {
    let statuses = cached_statuses(ui, game, root);
    let artifact = ArtifactRef::palette();
    let status = statuses.get(&artifact);
    let ready = status.is_some_and(|status| status.ready);
    let present = status.is_some_and(|status| status.present);
    let info = artifact_info(
        game,
        &artifact,
        Some(&statuses),
        crate::mesh_depth::DEFAULT_RESOLUTION,
    );
    let mut request = None;
    crate::data_manager::columns_row(
        ui,
        &info,
        trailing,
        |ui, width| {
            crate::ui_polish::list_label(
                ui,
                width,
                egui::RichText::new("Texture Palette"),
                "Texture Palette",
            );
        },
        |ui| {
            if let Some(action) = action_buttons(ui, busy, ready, present, false) {
                request = Some(Request::new(action, vec![artifact.clone()]));
            }
        },
    );
    finish_request(ui, request)
}

fn finish_request(ui: &egui::Ui, request: Option<Request>) -> Option<Request> {
    request.map(|mut request| {
        request.background = background_enabled(ui) && !request.is_delete();
        request.regenerate_dependents = true;
        request
    })
}

/// Import Data terrain table plus compact bulk controls. Import,
/// reimport and generate requests start immediately; deletes
/// route to the single setup confirmation.
pub fn panel(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    root: &Path,
    busy: bool,
    _mesh_depth_enabled: bool,
) -> Option<Request> {
    let statuses = cached_statuses(ui, game, root);
    let mut request = None;

    let scope_id = ui.id().with("map_artifact_scope");
    let mut scope = ui
        .ctx()
        .data_mut(|data| data.get_temp::<String>(scope_id))
        .unwrap_or_else(|| "all".into());
    crate::ui_polish::button_group(ui, |ui| {
        egui::ComboBox::from_id_salt("map_artifact_scope")
            .selected_text(match scope.as_str() {
                "grids" => "Terrain Grid",
                "meshes" => "Terrain Mesh",
                "textures" => "Texture Palette",
                _ => "All Map Data",
            })
            .show_ui(ui, |ui| {
                for (value, label) in [
                    ("all", "All Map Data"),
                    ("grids", "Terrain Grid"),
                    ("meshes", "Terrain Mesh"),
                    ("textures", "Texture Palette"),
                ] {
                    ui.selectable_value(&mut scope, value.into(), label);
                }
            });
        for (action, label) in [
            ("import", "Import All Missing"),
            ("reimport", "Reimport All"),
            ("delete", "Delete All\u{2026}"),
        ] {
            let button = if action == "delete" {
                crate::ui_polish::danger_button(label)
            } else {
                egui::Button::new(label)
            };
            let response = ui.add_enabled(!busy, button);
            if busy {
                response.disabled_hover_text_once("Wait for the current import to finish.");
            } else if response.clicked() {
                let artifacts: Vec<ArtifactRef> = statuses
                    .all()
                    .into_iter()
                    .filter(|status| {
                        // Scanner Terrain mapping is disabled entirely and
                        // Mesh Depth belongs to Unfinished.
                        let mini2_mapping = status.artifact.kind == ArtifactKind::Mapping
                            && map_artifacts::option(&status.artifact.id)
                                .is_some_and(|option| option.source == "mini2");
                        let in_scope = match scope.as_str() {
                            "grids" => status.artifact.kind == ArtifactKind::Grid,
                            "meshes" => status.artifact.kind == ArtifactKind::Mesh,
                            "textures" => matches!(
                                status.artifact.kind,
                                ArtifactKind::Palette | ArtifactKind::Mapping
                            ),
                            _ => status.artifact.kind != ArtifactKind::MeshDepth,
                        };
                        in_scope
                            && !mini2_mapping
                            && match action {
                                "import" => !status.ready,
                                _ => status.present,
                            }
                    })
                    .map(|status| status.artifact.clone())
                    .collect();
                if !artifacts.is_empty() {
                    request = Some(Request::new(action, artifacts));
                }
            }
        }
    });
    ui.ctx().data_mut(|data| data.insert_temp(scope_id, scope));

    map_data_table(ui, game, true, |ui, column, source, detail| match column {
        MapColumn::Grids => {
            if let Some(option) = source.grids.get(detail) {
                let label = map_artifacts::grid_cell_label(option);
                panel_detail_row(
                    ui,
                    game,
                    &ArtifactRef::grid(&option.id),
                    &label,
                    &statuses,
                    busy,
                    &mut request,
                );
            }
        }
        MapColumn::Mesh => {
            if let Some(option) = source.meshes.get(detail) {
                let label = map_artifacts::detail_label(option);
                panel_detail_row(
                    ui,
                    game,
                    &ArtifactRef::mesh(&option.id),
                    &label,
                    &statuses,
                    busy,
                    &mut request,
                );
            }
        }
        MapColumn::Mapping => {
            if let Some(option) = source.meshes.get(detail) {
                if !mapping_enabled(option) {
                    ui.add_enabled_ui(false, |ui| {
                        ui.label("Disabled");
                    });
                    return;
                }
                let label = map_artifacts::detail_label(option);
                panel_detail_row(
                    ui,
                    game,
                    &ArtifactRef::mapping(&option.id),
                    &label,
                    &statuses,
                    busy,
                    &mut request,
                );
            }
        }
    });

    finish_request(ui, request)
}

/// Pairs the Mesh Depth row acts on: every present pair plus
/// the selected terrain pair (`(grid, mesh)`), always included
/// so Generate creates the sidecar the map will actually use
/// even when another pair is already present. The Full Terrain
/// 1 m pair is the fallback only when neither exists.
pub fn mesh_depth_panel_artifacts(
    present: Vec<ArtifactRef>,
    selected: &(Option<String>, Option<String>),
) -> Vec<ArtifactRef> {
    let mut artifacts = present;
    if let (Some(grid), Some(mesh)) = selected {
        let pair = ArtifactRef::mesh_depth(mesh, grid);
        if pair.is_valid() && !artifacts.contains(&pair) {
            artifacts.push(pair);
        }
    }
    if artifacts.is_empty() {
        vec![ArtifactRef::mesh_depth(
            map_artifacts::DEFAULT_MESH_ID,
            map_artifacts::DEFAULT_GRID_ID,
        )]
    } else {
        artifacts
    }
}

/// Mesh Depth as one Unfinished row in Import Data: aggregate
/// status, time and size, with Generate/Regenerate and Delete
/// acting on every present pair plus the selected terrain pair.
pub fn mesh_depth_panel(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    root: &Path,
    busy: bool,
    trailing: f32,
    selected: &(Option<String>, Option<String>),
) -> Option<Request> {
    let statuses = cached_statuses(ui, game, root);
    let present: Vec<ArtifactRef> = statuses
        .mesh_depth
        .iter()
        .filter(|status| status.present)
        .map(|status| status.artifact.clone())
        .collect();
    let artifacts = mesh_depth_panel_artifacts(present.clone(), selected);
    let info = artifacts_info(
        game,
        &artifacts,
        Some(&statuses),
        crate::mesh_depth::DEFAULT_RESOLUTION,
    );
    let ready = !present.is_empty() && artifacts.iter().all(|artifact| statuses.ready(artifact));
    let mut request = None;
    crate::data_manager::columns_row(
        ui,
        &info,
        trailing,
        |ui, width| {
            crate::ui_polish::list_label(
                ui,
                width,
                egui::RichText::new("Mesh Depth"),
                "Mesh Depth",
            );
        },
        |ui| {
            if let Some(action) = action_buttons(ui, busy, ready, !present.is_empty(), true) {
                request = Some(Request::new(action, artifacts.clone()));
            }
        },
    );
    finish_request(ui, request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_depth_panel_always_includes_selected_pair() {
        let selected = (Some("full-1m".to_owned()), Some("full-quarter".to_owned()));
        // No pair present: the selected pair, not the default.
        assert_eq!(
            mesh_depth_panel_artifacts(Vec::new(), &selected),
            vec![ArtifactRef::mesh_depth("full-quarter", "full-1m")]
        );
        // Another pair present: selected is added, not ignored.
        let present = vec![ArtifactRef::mesh_depth("full-1m", "full-1m")];
        assert_eq!(
            mesh_depth_panel_artifacts(present.clone(), &selected),
            vec![
                ArtifactRef::mesh_depth("full-1m", "full-1m"),
                ArtifactRef::mesh_depth("full-quarter", "full-1m"),
            ]
        );
        // Already present: no duplicate.
        assert_eq!(
            mesh_depth_panel_artifacts(
                vec![ArtifactRef::mesh_depth("full-quarter", "full-1m")],
                &selected,
            ),
            vec![ArtifactRef::mesh_depth("full-quarter", "full-1m")]
        );
        // No selection and nothing present: default pair.
        assert_eq!(
            mesh_depth_panel_artifacts(Vec::new(), &(None, None)),
            vec![ArtifactRef::mesh_depth(
                map_artifacts::DEFAULT_MESH_ID,
                map_artifacts::DEFAULT_GRID_ID,
            )]
        );
    }

    #[test]
    fn catalogue_has_modular_sources_and_rational_details() {
        let records = options_for(crate::game_profile::Game::Subnautica);
        assert_eq!(records.len(), 9);
        assert_eq!(records.iter().filter(|o| o.source == "mini2").count(), 3);
        assert_eq!(records.iter().filter(|o| o.source == "full").count(), 6);
        assert_eq!(
            records.iter().find(|o| o.id == "full-1m").unwrap().label,
            "Full Terrain – 1 m"
        );
        assert_eq!(
            records.iter().find(|o| o.id == "mini2-1m").unwrap().label,
            "Scanner Terrain – 1 m"
        );
    }

    #[test]
    fn section_reimport_replaces_present_artifacts_not_defaults() {
        let status = |artifact: ArtifactRef, present: bool| map_artifacts::Status {
            artifact,
            ready: present,
            usable: present,
            present,
            bytes: 0,
            failed: false,
            failure_key: String::new(),
            detail: None,
            mesh_depth_resolution: None,
        };
        let statuses = |present: Vec<ArtifactRef>| Statuses {
            grids: present
                .iter()
                .filter(|a| a.kind == ArtifactKind::Grid)
                .map(|a| status(a.clone(), true))
                .collect(),
            meshes: present
                .iter()
                .filter(|a| a.kind == ArtifactKind::Mesh)
                .map(|a| status(a.clone(), true))
                .collect(),
            palette: status(
                ArtifactRef::palette(),
                present.contains(&ArtifactRef::palette()),
            ),
            mappings: present
                .iter()
                .filter(|a| a.kind == ArtifactKind::Mapping)
                .map(|a| status(a.clone(), true))
                .collect(),
            mesh_depth: present
                .iter()
                .filter(|a| a.kind == ArtifactKind::MeshDepth)
                .map(|a| status(a.clone(), true))
                .collect(),
        };
        for (game, present) in [
            (
                crate::game_profile::Game::Subnautica,
                vec![
                    ArtifactRef::grid("full-1m"),
                    ArtifactRef::mesh("full-1m"),
                    ArtifactRef::palette(),
                    ArtifactRef::mapping("full-1m"),
                ],
            ),
            (
                crate::game_profile::Game::Subnautica,
                vec![ArtifactRef::grid("mini2-4m"), ArtifactRef::mesh("mini2-4m")],
            ),
            (
                crate::game_profile::Game::BelowZero,
                vec![ArtifactRef::grid("full-1m"), ArtifactRef::mesh("full-1m")],
            ),
        ] {
            // Map Features owns Texture Palette only.
            let expected: Vec<_> = present
                .iter()
                .filter(|a| a.kind == ArtifactKind::Palette)
                .cloned()
                .collect();
            assert_eq!(
                section_artifacts("map", game, &statuses(present.clone()), false, 2048),
                if expected.is_empty() {
                    vec![ArtifactRef::palette()]
                } else {
                    expected
                }
            );
        }
        // Mesh Depth is All-only, and fresh All uses the game's defaults.
        let mut present = vec![ArtifactRef::grid("full-1m")];
        present.push(ArtifactRef::mesh_depth("full-1m", "full-1m"));
        assert_eq!(
            section_artifacts(
                "terrain",
                crate::game_profile::Game::Subnautica,
                &statuses(present.clone()),
                true,
                4096,
            ),
            vec![ArtifactRef::grid("full-1m")]
        );
        assert_eq!(
            section_artifacts(
                "all",
                crate::game_profile::Game::Subnautica,
                &statuses(present.clone()),
                true,
                4096,
            ),
            present
        );
        assert_eq!(
            section_artifacts(
                "all",
                crate::game_profile::Game::BelowZero,
                &statuses(Vec::new()),
                false,
                2048,
            ),
            map_artifacts::fresh_default_artifacts(crate::game_profile::Game::BelowZero)
        );
    }

    #[test]
    fn detail_rows_align_same_size_across_columns() {
        let columns = map_columns();
        let sources = source_rows(crate::game_profile::Game::Subnautica);
        assert_eq!(sources.len(), 2);
        let mini2 = sources
            .iter()
            .find(|source| source.label == "Scanner Terrain")
            .unwrap();
        assert_eq!(
            mini2.detail_row_ids(&columns),
            vec![
                vec![
                    Some("mini2-4m".into()),
                    Some("mini2-4m".into()),
                    Some("mini2-4m".into())
                ],
                vec![
                    Some("mini2-2m".into()),
                    Some("mini2-2m".into()),
                    Some("mini2-2m".into())
                ],
                vec![
                    Some("mini2-1m".into()),
                    Some("mini2-1m".into()),
                    Some("mini2-1m".into())
                ],
            ]
        );
        let full = sources
            .iter()
            .find(|source| source.label == "Full Terrain")
            .unwrap();
        let rows = full.detail_row_ids(&columns);
        assert_eq!(rows.len(), 6);
        assert_eq!(
            rows[2],
            vec![
                Some("full-1m".into()),
                Some("full-1m".into()),
                Some("full-1m".into())
            ]
        );
        // Sub-metre rows keep an empty Grids cell so Mesh and
        // Mapping stay in the same structural row.
        assert_eq!(rows[3][0], None);
        assert_eq!(rows[3][1].as_deref(), Some("full-half"));
        assert_eq!(rows[3][2].as_deref(), Some("full-half"));
        assert_eq!(map_columns().len(), 3);
        // Scanner Terrain mapping is disabled entirely; Full mapping is not.
        assert!(!mapping_enabled(map_artifacts::option("mini2-1m").unwrap()));
        assert!(mapping_enabled(map_artifacts::option("full-1m").unwrap()));

        let bz_sources = source_rows(crate::game_profile::Game::BelowZero);
        assert_eq!(bz_sources.len(), 1);
        assert_eq!(bz_sources[0].label, "Full Terrain");
        assert_eq!(bz_sources[0].detail_row_ids(&columns).len(), 6);
    }

    #[test]
    fn options_are_per_game_not_active_game() {
        assert_eq!(options_for(crate::game_profile::Game::Subnautica).len(), 9);
        let bz = options_for(crate::game_profile::Game::BelowZero);
        assert_eq!(bz.len(), 6);
        assert!(bz.iter().all(|o| o.source == "full"));
    }

    #[test]
    fn selection_toggles_apply_dependency_rules() {
        let mut selection = Selection::default();
        apply_selection_change(&mut selection, &ArtifactRef::mapping("full-half"), true);
        assert!(selection.mappings.contains("full-half"));
        assert!(selection.meshes.contains("full-half"));
        assert!(selection.palette);
        apply_selection_change(&mut selection, &ArtifactRef::mesh("full-half"), false);
        assert!(!selection.mappings.contains("full-half"));
        apply_selection_change(&mut selection, &ArtifactRef::mapping("full-1m"), true);
        apply_selection_change(&mut selection, &ArtifactRef::palette(), false);
        assert!(selection.mappings.is_empty());
        // Scanner Terrain mapping is disabled entirely.
        apply_selection_change(&mut selection, &ArtifactRef::mapping("mini2-1m"), true);
        assert!(!selection.mappings.contains("mini2-1m"));
        assert!(!selection.meshes.contains("mini2-1m"));
        apply_selection_change(
            &mut selection,
            &ArtifactRef::mesh_depth("full-half", "full-1m"),
            true,
        );
        assert!(selection.meshes.contains("full-half"));
        assert!(selection.grids.contains("full-1m"));
    }

    #[test]
    fn panel_table_hides_mini2_for_below_zero() {
        let root = std::env::temp_dir().join(format!(
            "atlas-map-panel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let render = |game| {
            let ctx = egui::Context::default();
            let mut output = None;
            for _ in 0..3 {
                output = Some(ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1200.0, 2400.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let _ = panel(ui, game, &root, false, true);
                        });
                    },
                ));
            }
            output
                .unwrap()
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let labels = render(crate::game_profile::Game::Subnautica);
        for expected in [
            "Source",
            "Terrain Grid",
            "Terrain Mesh",
            "Texture Mapping",
            "Scanner Terrain",
            "Full Terrain",
            "Disabled",
            "Not Imported",
            "1/2 m",
        ] {
            assert!(labels.iter().any(|label| label == expected), "{expected}");
        }
        // Mesh Depth management lives in Unfinished, not Map Imports.
        assert!(!labels.iter().any(|label| label == "Mesh Depth"));
        assert!(!labels.iter().any(|label| label.contains("Unknown")));
        assert!(!labels.iter().any(|label| label.contains("Full Mesh")));
        assert!(!labels.iter().any(|label| label.contains("Map Artifacts")));
        assert!(!labels.iter().any(|label| label.contains("inferred")));
        let bz = render(crate::game_profile::Game::BelowZero);
        assert!(!bz.iter().any(|label| label.contains("Scanner Terrain")));
        let _ = std::fs::remove_dir_all(root);
    }
}
