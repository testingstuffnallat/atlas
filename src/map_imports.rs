//! Modular Map Data controls shared by full setup and Import
//! Data: one shared Texture Palette row above a table whose rows
//! are terrain sources and whose columns are Terrain Grids,
//! Terrain Mesh, Texture Mapping and, while Unfinished is enabled,
//! Mesh Depth. Artifact storage and verification live in
//! `atlas_core::map_artifacts`.
use crate::ui_polish::HoverTextOnce as _;
use atlas_core::map_artifacts::{self, ArtifactKind, ArtifactRef, Selection, Statuses};
use eframe::egui;
use std::path::{Path, PathBuf};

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
/// Mini2 Scanner artifacts.
pub fn options_for(game: crate::game_profile::Game) -> Vec<OptionRecord> {
    map_artifacts::mesh_options(game)
}

/// Artifacts a legacy core section routes to: Terrain Grids,
/// Terrain Mesh and Texture Palette/Mapping are modular artifacts
/// now, not core section imports. `map` is the default set for the
/// chosen source/detail; `all` is the fresh defaults.
pub fn section_artifacts(key: &str, full: bool, resolution: u32) -> Vec<ArtifactRef> {
    let detail = match resolution {
        1024 => "4m",
        4096 => "1m",
        _ => "2m",
    };
    let id = format!("{}-{detail}", if full { "full" } else { "mini2" });
    match key {
        "terrain" => vec![ArtifactRef::grid(&id)],
        "mesh3d" => vec![ArtifactRef::mesh(&id)],
        "terrain-colours" => vec![ArtifactRef::palette(), ArtifactRef::mapping(&id)],
        "map" => vec![
            ArtifactRef::grid(&id),
            ArtifactRef::mesh(&id),
            ArtifactRef::palette(),
            ArtifactRef::mapping(&id),
        ],
        "all" => map_artifacts::fresh_default_artifacts(crate::game_profile::Game::Subnautica),
        _ => Vec::new(),
    }
}

fn size(bytes: u64) -> String {
    crate::format::size_bytes(bytes)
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

/// Start legacy migration once per root in the background, so
/// Import Data shows migrated artifacts without blocking the UI on
/// hashing. The runner also migrates at job start.
pub fn trigger_migration(ctx: &egui::Context, game: crate::game_profile::Game, root: &Path) {
    static STARTED: std::sync::Mutex<Option<std::collections::BTreeSet<PathBuf>>> =
        std::sync::Mutex::new(None);
    let root = root.to_path_buf();
    let fresh = {
        let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
        started
            .get_or_insert_with(Default::default)
            .insert(root.clone())
    };
    if fresh {
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = map_artifacts::ensure_migrated(game, &root);
            ctx.request_repaint();
        });
    }
}

/// Compact estimate badge for one table row. Palette and Mapping
/// have no defensible separate estimate, so they show none rather
/// than a repeated Unknown. Inferred centres carry a `~` prefix.
pub fn compact_estimate_label(
    game: crate::game_profile::Game,
    artifact: &ArtifactRef,
    mesh_depth_resolution: usize,
) -> Option<String> {
    if artifact.kind == ArtifactKind::Mapping {
        return None;
    }
    if artifact.kind == ArtifactKind::Palette {
        // No defensible palette-only split exists; show the
        // measured combined Palette + Mapping centre, labelled.
        let (bytes, seconds) = crate::estimates::combined_textures(
            1.0,
            true,
            game == crate::game_profile::Game::BelowZero,
        );
        return Some(format!(
            "With Mapping, ~{}",
            crate::estimates::option_estimate(bytes, seconds)
        ));
    }
    if artifact.kind == ArtifactKind::MeshDepth {
        let (bytes, seconds) = crate::estimates::mesh_depth(mesh_depth_resolution);
        return Some(format!(
            "~{}",
            crate::estimates::option_estimate(bytes, seconds)
        ));
    }
    let option = map_artifacts::option(&artifact.id)
        .or_else(|| map_artifacts::option(map_artifacts::DEFAULT_MESH_ID))?;
    let estimate = crate::estimates::artifact(
        artifact.kind.as_str(),
        option.cell_metres,
        option.source == "full",
        option.raster_resolution,
        game == crate::game_profile::Game::BelowZero,
    );
    let label = crate::estimates::artifact_label(estimate);
    (!label.is_empty()).then_some(label)
}

/// Confirmation estimate for a plan: only missing prerequisites
/// and requested/regenerated parts count. An import of an already
/// ready artifact estimates nothing for it; palette and mapping
/// together use their measured combined centre, alone they stay
/// unknown. Returns (bytes, seconds, any_unknown).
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
        if action == "import" && statuses.ready(artifact) {
            continue;
        }
        if !artifacts.contains(artifact) {
            artifacts.push(artifact.clone());
        }
    }
    let below_zero = game == crate::game_profile::Game::BelowZero;
    let has_palette = artifacts.contains(&ArtifactRef::palette());
    let mappings: Vec<&ArtifactRef> = artifacts
        .iter()
        .filter(|artifact| artifact.kind == ArtifactKind::Mapping)
        .collect();
    // Palette plus at least one mapping: one combined centre for
    // the palette and the first mapping; further mappings are
    // unknown splits and stay flagged.
    let combined = if has_palette && !mappings.is_empty() {
        let option = map_artifacts::option(&mappings[0].id);
        option.map(|option| {
            crate::estimates::combined_textures(
                option.cell_metres,
                option.source == "full",
                below_zero,
            )
        })
    } else {
        None
    };
    let mut estimates = Vec::new();
    let mut skipped_mapping = false;
    for artifact in &artifacts {
        if artifact.kind == ArtifactKind::Palette && combined.is_some() {
            continue;
        }
        if artifact.kind == ArtifactKind::Mapping && combined.is_some() && !skipped_mapping {
            skipped_mapping = true;
            continue;
        }
        if artifact.kind == ArtifactKind::MeshDepth {
            let (bytes, seconds) = crate::estimates::mesh_depth(mesh_depth_resolution);
            estimates.push(crate::estimates::ArtifactEstimate {
                bytes: Some(bytes),
                seconds: Some(seconds),
                inferred: true,
            });
            continue;
        }
        let Some(option) = map_artifacts::option(&artifact.id)
            .or_else(|| map_artifacts::option(map_artifacts::DEFAULT_MESH_ID))
        else {
            continue;
        };
        estimates.push(crate::estimates::artifact(
            artifact.kind.as_str(),
            option.cell_metres,
            option.source == "full",
            option.raster_resolution,
            below_zero,
        ));
    }
    crate::estimates::artifacts_total(&estimates, combined)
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
        lines.push(format!("Auto Prerequisite: {}", artifact.label()));
    }
    for artifact in &plan.regenerate {
        lines.push(format!("Regenerate: {}", artifact.label()));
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
            if checked {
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
            MapColumn::Mesh | MapColumn::Mapping | MapColumn::MeshDepth => &self.meshes,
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
    MeshDepth,
}

impl MapColumn {
    fn label(self) -> &'static str {
        match self {
            Self::Grids => "Terrain Grids",
            Self::Mesh => "Terrain Mesh",
            Self::Mapping => "Texture Mapping",
            Self::MeshDepth => "Mesh Depth",
        }
    }
}

fn map_columns(mesh_depth_enabled: bool) -> Vec<MapColumn> {
    let mut columns = vec![MapColumn::Grids, MapColumn::Mesh, MapColumn::Mapping];
    if mesh_depth_enabled {
        columns.push(MapColumn::MeshDepth);
    }
    columns
}

/// Column widths for the table. Narrow widths compress every
/// column proportionally instead of stacking whole columns, so a
/// detail remains one structural row across Grids, Mesh, Mapping
/// and Mesh Depth at every width.
fn table_widths(ui: &egui::Ui, columns: &[MapColumn], panel: bool) -> Vec<f32> {
    let available = ui.available_width().max(0.0);
    let spacing = ui.spacing().item_spacing.x * columns.len() as f32;
    // Setup's table sits in the dashboard's left column, so the
    // source column is slimmer and Mapping gets enough width for
    // an Imported badge beside its detail label on one line.
    let source_width = if panel {
        (available * 0.18).clamp(82.0, 135.0)
    } else {
        (available * 0.14).clamp(96.0, 118.0)
    }
    .min(available);
    let remaining = (available - source_width - spacing).max(0.0);
    let weights: Vec<f32> = columns
        .iter()
        .map(|column| {
            if panel {
                1.0
            } else {
                match column {
                    MapColumn::Grids => 1.06,
                    MapColumn::Mesh => 1.14,
                    MapColumn::Mapping => 1.10,
                    MapColumn::MeshDepth => 1.06,
                }
            }
        })
        .collect();
    let total_weight: f32 = weights.iter().sum();
    let mut widths = vec![source_width];
    widths.extend(
        weights
            .iter()
            .map(|weight| remaining * weight / total_weight.max(f32::EPSILON)),
    );
    widths
}

fn table_detail_height(ui: &egui::Ui, widths: &[f32], panel: bool) -> f32 {
    let row_height = crate::ui_polish::row_height(ui);
    let narrowest = widths.iter().skip(1).copied().fold(f32::INFINITY, f32::min);
    if panel {
        if narrowest < 190.0 {
            row_height * 4.0 + crate::ui_polish::SPACE_MD * 2.0
        } else if narrowest < 300.0 {
            row_height * 3.0 + crate::ui_polish::SPACE_MD
        } else {
            row_height * 2.0 + crate::ui_polish::SPACE_MD
        }
    } else if narrowest < 180.0 {
        // Badges wrap below the detail label; allocate both lines
        // so nothing overlaps the next structural row.
        row_height * 2.0 + crate::ui_polish::SPACE_SM
    } else {
        compact_row_height(ui)
    }
}

/// Setup detail-row pitch: about 30pt at the default text size,
/// scaling with the row height at larger sizes.
fn compact_row_height(ui: &egui::Ui) -> f32 {
    (crate::ui_polish::row_height(ui) * 0.92).max(26.0)
}

/// Render the shared Map Data table as structural detail rows:
/// one horizontal row per detail index, with Grids, Mesh, Mapping
/// and optional Mesh Depth cells for that exact size. Empty cells
/// preserve alignment. Narrow widths compress cells and wrap
/// badges/buttons inside the row; columns never stack and no
/// horizontal scrollbar is introduced.
fn map_data_table(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    columns: Vec<MapColumn>,
    panel: bool,
    mut cell: impl FnMut(&mut egui::Ui, MapColumn, &SourceRow, usize),
) {
    let sources = source_rows(game);
    let widths = table_widths(ui, &columns, panel);
    let row_height = if panel {
        crate::ui_polish::row_height(ui)
    } else {
        compact_row_height(ui)
    };
    let narrowest = widths.iter().skip(1).copied().fold(f32::INFINITY, f32::min);
    let header_height = if narrowest < 120.0 {
        row_height * 2.0
    } else {
        row_height
    };
    let detail_height = table_detail_height(ui, &widths, panel);
    ui.horizontal(|ui| {
        for (index, width) in widths.iter().enumerate() {
            ui.allocate_ui_with_layout(
                egui::vec2(*width, header_height),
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

/// Status or estimate badge for one artifact row. Ready and failed
/// states replace the estimate; missing Palette/Mapping rows show
/// no badge at all.
fn artifact_badge_label(
    game: crate::game_profile::Game,
    artifact: &ArtifactRef,
    statuses: Option<&Statuses>,
    mesh_depth_resolution: usize,
) -> Option<(String, egui::Color32)> {
    let status = statuses.and_then(|statuses| statuses.get(artifact));
    if let Some(status) = status {
        if status.failed {
            return Some(("Failed Import".into(), crate::ui_polish::RED()));
        }
        if status.ready {
            return Some((
                format!("Imported, {}", size(status.bytes)),
                crate::ui_polish::GREEN(),
            ));
        }
        if status.present {
            return Some((
                status
                    .detail
                    .clone()
                    .unwrap_or_else(|| "Not Imported".into()),
                crate::ui_polish::GOLD(),
            ));
        }
    }
    compact_estimate_label(game, artifact, mesh_depth_resolution)
        .map(|estimate| (estimate, crate::ui_polish::MUTED()))
}

fn status_badge(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    artifact: &ArtifactRef,
    statuses: Option<&Statuses>,
    mesh_depth_resolution: usize,
    inline: bool,
) {
    // Setup rows wrap the whole badge below the label rather
    // than squeezing it; Import Data panel rows keep the
    // wrapping badge they already had.
    if let Some((text, color)) =
        artifact_badge_label(game, artifact, statuses, mesh_depth_resolution)
    {
        if inline {
            crate::ui_polish::badge_inline(ui, &text, color);
        } else {
            crate::ui_polish::badge_wrapped(ui, &text, color);
        }
    }
}

fn detail_row_height(ui: &egui::Ui, panel: bool) -> f32 {
    // Cell content fills the structural row allocated by
    // map_data_table; this height is that allocation's available
    // height, so wrapped badges/buttons stay inside the row.
    // Outside the table (Mesh Depth rows in Unfinished) the
    // available height is the whole card, so fall back to one
    // compact row instead of allocating all of it.
    let _ = panel;
    let compact = compact_row_height(ui);
    let available = ui.available_height();
    if available.is_finite() && available <= compact * 2.5 {
        available.max(compact)
    } else {
        compact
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
    let height = detail_row_height(ui, false);
    let badge = artifact_badge_label(game, artifact, statuses, mesh_depth_resolution);
    let inline = badge.as_ref().is_none_or(|(text, _)| {
        crate::ui_polish::badge_fits_beside_checkbox(ui, label, text, ui.available_width())
    });
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width().max(0.0), height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            if inline {
                ui.horizontal_wrapped(|ui| {
                    changed =
                        crate::ui_polish::checkbox_row_compact(ui, &mut value, label).changed();
                    if let Some((text, color)) = &badge {
                        crate::ui_polish::badge_inline(ui, text, *color);
                    }
                });
            } else {
                changed = crate::ui_polish::checkbox_row_compact(ui, &mut value, label).changed();
                if let Some((text, color)) = &badge {
                    crate::ui_polish::badge_inline(ui, text, *color);
                }
            }
        },
    );
    changed.then_some(value)
}

fn selected_total_label(
    game: crate::game_profile::Game,
    selection: &Selection,
    statuses: Option<&Statuses>,
    mesh_depth_enabled: bool,
    mesh_depth_resolution: usize,
) -> Option<String> {
    let statuses = statuses?;
    let mut requested = selection.artifacts();
    if mesh_depth_enabled {
        requested.extend(selection.mesh_depth_pairs());
    }
    if requested.is_empty() {
        return None;
    }
    let plan = map_artifacts::plan_import(&requested, statuses, true);
    let (bytes, seconds, unknown) =
        plan_estimate(game, &plan, statuses, "import", mesh_depth_resolution);
    if bytes == 0.0 && seconds == 0.0 {
        return Some(if unknown {
            "Estimate Unknown".to_owned()
        } else {
            "Imported".to_owned()
        });
    }
    Some(if unknown {
        format!(
            "~{}, Some Unknown",
            crate::estimates::total_estimate(bytes, seconds)
        )
    } else {
        format!("~{}", crate::estimates::total_estimate(bytes, seconds))
    })
}

pub fn section_status_label(
    state: Option<crate::data_manager::SectionState>,
) -> Option<(String, egui::Color32)> {
    use crate::data_manager::SectionStatus;
    match state {
        Some(state) if state.status == SectionStatus::Imported => Some((
            format!("Imported, {}", size(state.bytes)),
            crate::ui_polish::GREEN(),
        )),
        Some(state) if state.status == SectionStatus::Partial => Some((
            format!("Partial, {}", size(state.bytes)),
            crate::ui_polish::GOLD(),
        )),
        Some(_) => Some(("Failed Import".into(), crate::ui_polish::RED())),
        None => None,
    }
}

/// Compact checkbox with its badge beside the label when it
/// fits the cell, below it when it does not. Returns changed.
pub fn checkbox_with_badge(
    ui: &mut egui::Ui,
    checked: &mut bool,
    label: &str,
    badge: Option<(String, egui::Color32)>,
    cell_width: f32,
) -> bool {
    let inline = badge.as_ref().is_none_or(|(text, _)| {
        crate::ui_polish::badge_fits_beside_checkbox(ui, label, text, cell_width)
    });
    if inline {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            changed = crate::ui_polish::checkbox_row_compact(ui, checked, label).changed();
            if let Some((text, color)) = &badge {
                crate::ui_polish::badge_inline(ui, text, *color);
            }
        });
        changed
    } else {
        let changed = crate::ui_polish::checkbox_row_compact(ui, checked, label).changed();
        if let Some((text, color)) = &badge {
            crate::ui_polish::badge_inline(ui, text, *color);
        }
        changed
    }
}

/// Plain heading with a total badge beside it when it fits,
/// below it when it does not.
pub fn heading_with_badge(ui: &mut egui::Ui, title: &str, badge: Option<String>) {
    let inline = badge.as_ref().is_none_or(|text| {
        crate::ui_polish::badge_fits_beside_text(ui, title, text, ui.available_width())
    });
    if inline {
        ui.horizontal_wrapped(|ui| {
            ui.strong(title);
            if let Some(text) = &badge {
                crate::ui_polish::badge_inline(ui, text, crate::ui_polish::ACCENT());
            }
        });
    } else {
        ui.strong(title);
        if let Some(text) = &badge {
            crate::ui_polish::badge_inline(ui, text, crate::ui_polish::ACCENT());
        }
    }
}

/// Shared modular selection controls for full setup. Objects and
/// Biomes shares a row with Texture Palette; Map extras render
/// below the table inside the same card. Returns true when
/// anything changed.
pub fn selection_controls(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    statuses: Option<&Statuses>,
    selection: &mut Selection,
    _mesh_depth_enabled: bool,
    mesh_depth_resolution: usize,
    world: Option<(&mut bool, Option<crate::data_manager::SectionState>)>,
    mut extra_rows: impl FnMut(&mut egui::Ui) -> bool,
) -> bool {
    let mut changed = false;
    crate::ui_polish::card_compact(ui, |ui| {
        // Mesh Depth lives in Unfinished; Map Data total is
        // ordinary Map Data only.
        let total = selected_total_label(game, selection, statuses, false, mesh_depth_resolution);
        heading_with_badge(ui, "Map Data", total);
        // Objects and Biomes and the shared Texture Palette share
        // one row, half the card each, badges inline.
        let mut palette = selection.palette;
        let mut palette_changed = false;
        let gap = crate::ui_polish::SPACE_SM;
        let cell_width = if world.is_some() {
            ((ui.available_width() - gap) / 2.0).max(0.0)
        } else {
            ui.available_width().max(0.0)
        };
        ui.horizontal_top(|ui| {
            // Exact cell accounting, as in section rows.
            ui.spacing_mut().item_spacing.x = 0.0;
            if let Some((world_selected, world_status)) = world {
                ui.allocate_ui_with_layout(
                    egui::vec2(cell_width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(cell_width);
                        let badge = section_status_label(world_status).or_else(|| {
                            let below_zero = game == crate::game_profile::Game::BelowZero;
                            Some((
                                format!(
                                    "~{}",
                                    crate::estimates::section_estimate("world", below_zero)
                                ),
                                crate::ui_polish::MUTED(),
                            ))
                        });
                        if checkbox_with_badge(
                            ui,
                            world_selected,
                            "Objects and Biomes",
                            badge,
                            cell_width,
                        ) {
                            changed = true;
                        }
                    },
                );
                ui.add_space(gap);
            }
            ui.allocate_ui_with_layout(
                egui::vec2(cell_width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(cell_width);
                    let badge = artifact_badge_label(
                        game,
                        &ArtifactRef::palette(),
                        statuses,
                        mesh_depth_resolution,
                    );
                    palette_changed =
                        checkbox_with_badge(ui, &mut palette, "Texture Palette", badge, cell_width);
                },
            );
        });
        if palette_changed {
            apply_selection_change(selection, &ArtifactRef::palette(), palette);
            changed = true;
        }
        ui.separator();
        map_data_table(
            ui,
            game,
            map_columns(false),
            false,
            |ui, column, source, detail| {
                match column {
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
                            }
                        }
                    }
                    MapColumn::Mapping => {
                        if let Some(option) = source.meshes.get(detail) {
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
                                // Checking Mapping auto-checks its exact
                                // Mesh and the shared Palette.
                                apply_selection_change(selection, &artifact, value);
                                changed = true;
                            }
                        }
                    }
                    MapColumn::MeshDepth => {
                        if let Some(option) = source.meshes.get(detail) {
                            let grid = selection
                                .mesh_depth_pairs()
                                .into_iter()
                                .find(|pair| pair.id == option.id)
                                .and_then(|pair| pair.grid_id)
                                .or_else(|| map_artifacts::grid_id_for(&option.id))
                                .unwrap_or_else(|| map_artifacts::DEFAULT_GRID_ID.to_owned());
                            let artifact = ArtifactRef::mesh_depth(&option.id, &grid);
                            let label = map_artifacts::detail_label(option);
                            let checked = selection.mesh_depth.contains(&option.id);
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
                            }
                        }
                    }
                }
            },
        );
        ui.separator();
        if extra_rows(ui) {
            changed = true;
        }
    });
    changed
}

/// Per-mesh Mesh Depth checkboxes for setup's Unfinished group.
/// Checking one auto-checks its exact Mesh and a matching Grid
/// through the shared selection logic.
pub fn mesh_depth_selection_controls(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    statuses: Option<&Statuses>,
    selection: &mut Selection,
    mesh_depth_resolution: usize,
) -> bool {
    let mut changed = false;
    for source in source_rows(game) {
        ui.strong(source.label);
        for option in &source.meshes {
            let grid = selection
                .mesh_depth_pairs()
                .into_iter()
                .find(|pair| pair.id == option.id)
                .and_then(|pair| pair.grid_id)
                .or_else(|| map_artifacts::grid_id_for(&option.id))
                .unwrap_or_else(|| map_artifacts::DEFAULT_GRID_ID.to_owned());
            let artifact = ArtifactRef::mesh_depth(&option.id, &grid);
            let label = map_artifacts::detail_label(option);
            let checked = selection.mesh_depth.contains(&option.id);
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
            }
        }
    }
    changed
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
    let import = ui.add_enabled(!busy, egui::Button::new(import_label));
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
    // No Delete button when nothing is imported.
    if present {
        let delete = ui.add_enabled(!busy, crate::ui_polish::danger_button("Delete\u{2026}"));
        if busy {
            delete.disabled_hover_text_once("Wait for the current import to finish.");
        } else if delete.clicked() {
            action = Some("delete");
        }
    }
    action
}

fn panel_detail_row(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    artifact: &ArtifactRef,
    label: &str,
    extra_badge: Option<&str>,
    statuses: &Statuses,
    busy: bool,
    generate: bool,
    request: &mut Option<Request>,
) {
    let status = statuses.get(artifact);
    let ready = status.is_some_and(|status| status.ready);
    let present = status.is_some_and(|status| status.present);
    let height = detail_row_height(ui, true);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width().max(0.0), height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(label);
                if let Some(extra) = extra_badge {
                    crate::ui_polish::badge_wrapped(ui, extra, crate::ui_polish::MUTED());
                }
                status_badge(
                    ui,
                    game,
                    artifact,
                    Some(statuses),
                    crate::mesh_depth::DEFAULT_RESOLUTION,
                    false,
                );
            });
            ui.horizontal_wrapped(|ui| {
                if let Some(action) = action_buttons(ui, busy, ready, present, generate)
                    && request.is_none()
                {
                    *request = Some(Request::new(action, vec![artifact.clone()]));
                }
            });
        },
    );
}

fn panel_mesh_depth_artifact(option: &OptionRecord, statuses: &Statuses) -> ArtifactRef {
    // Pair with the ready same-source grid where possible, else the
    // mesh's own grid as an auto prerequisite.
    let own = map_artifacts::grid_id_for(&option.id)
        .unwrap_or_else(|| map_artifacts::DEFAULT_GRID_ID.to_owned());
    let grid = if statuses.ready(&ArtifactRef::grid(&own)) {
        own
    } else if let Some(ready) = statuses.grids.iter().find(|status| {
        status.ready
            && map_artifacts::option(&status.artifact.id)
                .is_some_and(|grid| grid.source == option.source)
    }) {
        ready.artifact.id.clone()
    } else {
        own
    };
    ArtifactRef::mesh_depth(&option.id, &grid)
}

/// Import Data map artifact panel. Import, reimport and generate
/// requests start immediately; deletes route to setup confirmation.
pub fn panel(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    root: &Path,
    busy: bool,
    _mesh_depth_enabled: bool,
) -> Option<Request> {
    panel_impl(ui, game, root, busy, false)
}

/// Mesh Depth management inside Import Data's Unfinished group:
/// same statuses, actions and bulk controls, Mesh Depth only.
pub fn mesh_depth_panel(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    root: &Path,
    busy: bool,
) -> Option<Request> {
    panel_impl(ui, game, root, busy, true)
}

fn panel_impl(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    root: &Path,
    busy: bool,
    mesh_depth_only: bool,
) -> Option<Request> {
    trigger_migration(ui.ctx(), game, root);
    let statuses = cached_statuses(ui, game, root);
    let mut request = None;

    let background_id = ui.id().with(("map_artifact_background", mesh_depth_only));
    let mut background = ui
        .ctx()
        .data_mut(|data| data.get_temp::<bool>(background_id))
        .unwrap_or(false);
    ui.checkbox(&mut background, "Import in Background")
        .hover_text_once("Queue imports for this game and keep using any tab while they run.");
    ui.ctx()
        .data_mut(|data| data.insert_temp(background_id, background));

    let scope_id = ui.id().with(("map_artifact_scope", mesh_depth_only));
    let mut scope = ui
        .ctx()
        .data_mut(|data| data.get_temp::<String>(scope_id))
        .unwrap_or_else(|| {
            if mesh_depth_only {
                "mesh-depth".into()
            } else {
                "all".into()
            }
        });
    crate::ui_polish::button_group(ui, |ui| {
        egui::ComboBox::from_id_salt("map_artifact_scope")
            .selected_text(match scope.as_str() {
                "grids" => "Terrain Grids",
                "meshes" => "Terrain Mesh",
                "textures" => "Palette and Mappings",
                "mesh-depth" => "Mesh Depth",
                _ => "All Map Data",
            })
            .show_ui(ui, |ui| {
                if mesh_depth_only {
                    ui.selectable_value(&mut scope, "mesh-depth".into(), "Mesh Depth");
                } else {
                    for (value, label) in [
                        ("all", "All Map Data"),
                        ("grids", "Terrain Grids"),
                        ("meshes", "Terrain Mesh"),
                        ("textures", "Palette and Mappings"),
                    ] {
                        ui.selectable_value(&mut scope, value.into(), label);
                    }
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
                        let in_scope = match scope.as_str() {
                            "grids" => status.artifact.kind == ArtifactKind::Grid,
                            "meshes" => status.artifact.kind == ArtifactKind::Mesh,
                            "textures" => matches!(
                                status.artifact.kind,
                                ArtifactKind::Palette | ArtifactKind::Mapping
                            ),
                            "mesh-depth" => status.artifact.kind == ArtifactKind::MeshDepth,
                            _ => status.artifact.kind != ArtifactKind::MeshDepth,
                        };
                        in_scope
                            && match action {
                                "import" => !status.ready,
                                "reimport" => status.present,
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

    crate::ui_polish::card(ui, |ui| {
        ui.strong(if mesh_depth_only {
            "Mesh Depth"
        } else {
            "Map Data"
        });
        ui.separator();
        // Shared palette: one row above the source table.
        if !mesh_depth_only {
            ui.horizontal_wrapped(|ui| {
                ui.label("Texture Palette");
                status_badge(
                    ui,
                    game,
                    &ArtifactRef::palette(),
                    Some(&statuses),
                    crate::mesh_depth::DEFAULT_RESOLUTION,
                    false,
                );
                let status = statuses.get(&ArtifactRef::palette());
                let ready = status.is_some_and(|status| status.ready);
                let present = status.is_some_and(|status| status.present);
                if let Some(action) = action_buttons(ui, busy, ready, present, false)
                    && request.is_none()
                {
                    request = Some(Request::new(action, vec![ArtifactRef::palette()]));
                }
            });
            ui.separator();
        }
        map_data_table(
            ui,
            game,
            if mesh_depth_only {
                vec![MapColumn::MeshDepth]
            } else {
                map_columns(false)
            },
            true,
            |ui, column, source, detail| match column {
                MapColumn::Grids => {
                    if let Some(option) = source.grids.get(detail) {
                        let label = map_artifacts::grid_cell_label(option);
                        let raster = map_artifacts::raster_label(option);
                        panel_detail_row(
                            ui,
                            game,
                            &ArtifactRef::grid(&option.id),
                            &label,
                            Some(&raster),
                            &statuses,
                            busy,
                            false,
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
                            None,
                            &statuses,
                            busy,
                            false,
                            &mut request,
                        );
                    }
                }
                MapColumn::Mapping => {
                    if let Some(option) = source.meshes.get(detail) {
                        let label = map_artifacts::detail_label(option);
                        panel_detail_row(
                            ui,
                            game,
                            &ArtifactRef::mapping(&option.id),
                            &label,
                            None,
                            &statuses,
                            busy,
                            false,
                            &mut request,
                        );
                    }
                }
                MapColumn::MeshDepth => {
                    if let Some(option) = source.meshes.get(detail) {
                        let label = map_artifacts::detail_label(option);
                        let artifact = panel_mesh_depth_artifact(option, &statuses);
                        panel_detail_row(
                            ui,
                            game,
                            &artifact,
                            &label,
                            None,
                            &statuses,
                            busy,
                            true,
                            &mut request,
                        );
                    }
                }
            },
        );
    });

    if let Some(mut new_request) = request.take() {
        new_request.background = background && !new_request.is_delete();
        new_request.regenerate_dependents = true;
        request = Some(new_request);
    }
    request
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "Mini2 Scanner – 1 m"
        );
    }

    #[test]
    fn detail_rows_align_same_size_across_columns() {
        let columns = map_columns(true);
        let sources = source_rows(crate::game_profile::Game::Subnautica);
        assert_eq!(sources.len(), 2);
        let mini2 = sources
            .iter()
            .find(|source| source.label == "Mini2 Scanner")
            .unwrap();
        assert_eq!(
            mini2.detail_row_ids(&columns),
            vec![
                vec![
                    Some("mini2-4m".into()),
                    Some("mini2-4m".into()),
                    Some("mini2-4m".into()),
                    Some("mini2-4m".into())
                ],
                vec![
                    Some("mini2-2m".into()),
                    Some("mini2-2m".into()),
                    Some("mini2-2m".into()),
                    Some("mini2-2m".into())
                ],
                vec![
                    Some("mini2-1m".into()),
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
                Some("full-1m".into()),
                Some("full-1m".into())
            ]
        );
        // Sub-metre rows keep an empty Grids cell so Mesh, Mapping
        // and Mesh Depth stay in the same structural row.
        assert_eq!(rows[3][0], None);
        assert_eq!(rows[3][1].as_deref(), Some("full-half"));
        assert_eq!(rows[3][2].as_deref(), Some("full-half"));
        assert_eq!(rows[3][3].as_deref(), Some("full-half"));
        assert_eq!(map_columns(false).len(), 3);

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
            "Map Data",
            "Texture Palette",
            "Terrain Grids",
            "Terrain Mesh",
            "Texture Mapping",
            "Mini2 Scanner",
            "Full Terrain",
            "4096 × 4096",
            "1/2 m",
        ] {
            assert!(labels.iter().any(|label| label == expected), "{expected}");
        }
        // Mesh Depth management lives in Unfinished, not Map Imports.
        assert!(!labels.iter().any(|label| label == "Mesh Depth"));
        assert!(!labels.iter().any(|label| label.contains("Full Mesh")));
        assert!(!labels.iter().any(|label| label.contains("Map Artifacts")));
        assert!(!labels.iter().any(|label| label.contains("inferred")));
        assert!(!labels.iter().any(|label| label == "Unknown"));
        let bz = render(crate::game_profile::Game::BelowZero);
        assert!(!bz.iter().any(|label| label.contains("Mini2")));
        let _ = std::fs::remove_dir_all(root);
    }
}
