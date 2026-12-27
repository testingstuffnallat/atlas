//! Modular map import controls shared by full setup and Import
//! Data: one shared Texture Palette row, Terrain Grids grouped by
//! source, Terrain Mesh grouped by source with separate Mesh and
//! Mapping controls, and Mesh Depth per mesh while Unfinished is
//! enabled. Artifact storage and verification live in
//! `atlas_core::map_artifacts`.
use crate::ui_polish::HoverTextOnce as _;
use atlas_core::map_artifacts::{self, ArtifactKind, ArtifactRef, Selection, Statuses};
use eframe::egui;
use std::path::{Path, PathBuf};

pub use atlas_core::map_artifacts::OptionRecord;

/// One map artifact job: import, reimport, delete or Mesh Depth
/// generate for a set of artifacts. Prerequisites and dependent
/// regeneration are planned from verified statuses at confirmation
/// and again in the runner, so a queued background job stays bound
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
            format!("{} Map Artifacts", self.artifacts.len())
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

/// Verified statuses, cached briefly per root/game so verification
/// (manifest and tile checks) does not run on every UI frame.
pub fn cached_statuses(ui: &egui::Ui, game: crate::game_profile::Game, root: &Path) -> Statuses {
    #[derive(Clone)]
    struct Cached {
        game: crate::game_profile::Game,
        root: PathBuf,
        at: std::time::Instant,
        statuses: Statuses,
    }
    let id = ui.id().with("map_artifact_statuses");
    let cached = ui.ctx().data_mut(|data| data.get_temp::<Cached>(id));
    if let Some(cached) = cached
        && cached.game == game
        && cached.root == root
        && cached.at.elapsed() < std::time::Duration::from_secs(1)
    {
        return cached.statuses;
    }
    let statuses = map_artifacts::statuses_for(game, root);
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            id,
            Cached {
                game,
                root: root.to_path_buf(),
                at: std::time::Instant::now(),
                statuses: statuses.clone(),
            },
        )
    });
    statuses
}

/// Start legacy migration once per root in the background, so
/// Import Data shows migrated artifacts without blocking the UI on
/// hashing. The runner also migrates at job start.
fn trigger_migration(ctx: &egui::Context, game: crate::game_profile::Game, root: &Path) {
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

/// Estimate label for one artifact row.
pub fn artifact_estimate_label(
    game: crate::game_profile::Game,
    artifact: &ArtifactRef,
    mesh_depth_resolution: usize,
) -> String {
    if artifact.kind == ArtifactKind::MeshDepth {
        let (bytes, seconds) = crate::estimates::mesh_depth(mesh_depth_resolution);
        return crate::estimates::option_estimate(bytes, seconds);
    }
    let option = map_artifacts::option(&artifact.id)
        .or_else(|| map_artifacts::option(map_artifacts::DEFAULT_MESH_ID));
    let Some(option) = option else {
        return "Unknown".into();
    };
    crate::estimates::artifact_label(crate::estimates::artifact(
        artifact.kind.as_str(),
        option.cell_metres,
        option.source == "full",
        option.raster_resolution,
        game == crate::game_profile::Game::BelowZero,
    ))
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

/// Short confirmation lines naming prerequisites, regeneration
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

fn status_text(
    game: crate::game_profile::Game,
    artifact: &ArtifactRef,
    statuses: Option<&Statuses>,
    mesh_depth_resolution: usize,
) -> (String, bool) {
    let estimate = artifact_estimate_label(game, artifact, mesh_depth_resolution);
    let Some(status) = statuses.and_then(|statuses| statuses.get(artifact)) else {
        return (estimate, false);
    };
    if status.failed {
        return (format!("Failed Import, {estimate}"), true);
    }
    if status.ready {
        return (format!("Imported, {}", size(status.bytes)), false);
    }
    if status.present {
        let detail = status
            .detail
            .clone()
            .unwrap_or_else(|| "Not Imported".to_owned());
        return (format!("{detail}, {estimate}"), false);
    }
    (estimate, false)
}

fn selection_row(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    artifact: &ArtifactRef,
    label: &str,
    checked: bool,
    statuses: Option<&Statuses>,
    mesh_depth_resolution: usize,
) -> Option<bool> {
    let (text, failed) = status_text(game, artifact, statuses, mesh_depth_resolution);
    let mut value = checked;
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        changed = crate::ui_polish::checkbox_row(ui, &mut value, label).changed();
        if failed {
            ui.colored_label(crate::ui_polish::RED(), text);
        } else {
            ui.weak(text);
        }
    });
    changed.then_some(value)
}

/// Shared modular selection controls for full setup. Returns true
/// when the selection changed.
pub fn selection_controls(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    statuses: Option<&Statuses>,
    selection: &mut Selection,
    mesh_depth_enabled: bool,
    mesh_depth_resolution: usize,
) -> bool {
    let mut changed = false;
    let mut toggle = |selection: &mut Selection, artifact: ArtifactRef, value: Option<bool>| {
        if let Some(checked) = value {
            apply_selection_change(selection, &artifact, checked);
            changed = true;
        }
    };
    ui.strong("Texture Palette");
    let value = selection_row(
        ui,
        game,
        &ArtifactRef::palette(),
        "Texture Palette",
        selection.palette,
        statuses,
        mesh_depth_resolution,
    );
    toggle(selection, ArtifactRef::palette(), value);

    crate::ui_polish::collapsing_header(ui, "Terrain Grids")
        .id_salt("setup-terrain-grids")
        .default_open(true)
        .show(ui, |ui| {
            for source in ["mini2", "full"] {
                let grids: Vec<_> = map_artifacts::grid_options(game)
                    .into_iter()
                    .filter(|option| option.source == source)
                    .collect();
                if grids.is_empty() {
                    continue;
                }
                ui.strong(map_artifacts::source_label(&grids[0]));
                for option in grids {
                    let artifact = ArtifactRef::grid(&option.id);
                    let label = format!("{} Grid", map_artifacts::grid_cell_label(&option));
                    let checked = selection.grids.contains(&option.id);
                    let value = selection_row(
                        ui,
                        game,
                        &artifact,
                        &label,
                        checked,
                        statuses,
                        mesh_depth_resolution,
                    );
                    toggle(selection, artifact, value);
                }
            }
        });

    crate::ui_polish::collapsing_header(ui, "Terrain Mesh")
        .id_salt("setup-terrain-mesh")
        .default_open(true)
        .show(ui, |ui| {
            for source in ["mini2", "full"] {
                let meshes: Vec<_> = map_artifacts::mesh_options(game)
                    .into_iter()
                    .filter(|option| option.source == source)
                    .collect();
                if meshes.is_empty() {
                    continue;
                }
                ui.strong(map_artifacts::source_label(&meshes[0]));
                for option in meshes {
                    let detail = map_artifacts::detail_label(&option);
                    let artifact = ArtifactRef::mesh(&option.id);
                    let checked = selection.meshes.contains(&option.id);
                    let value = selection_row(
                        ui,
                        game,
                        &artifact,
                        &format!("{detail} Mesh"),
                        checked,
                        statuses,
                        mesh_depth_resolution,
                    );
                    toggle(selection, artifact, value);
                    ui.indent(("mapping", &option.id), |ui| {
                        let artifact = ArtifactRef::mapping(&option.id);
                        let checked = selection.mappings.contains(&option.id);
                        let value = selection_row(
                            ui,
                            game,
                            &artifact,
                            &format!("{detail} Mapping"),
                            checked,
                            statuses,
                            mesh_depth_resolution,
                        );
                        toggle(selection, artifact, value);
                        if mesh_depth_enabled {
                            let grid = selection
                                .mesh_depth_pairs()
                                .into_iter()
                                .find(|pair| pair.id == option.id)
                                .and_then(|pair| pair.grid_id)
                                .or_else(|| map_artifacts::grid_id_for(&option.id))
                                .unwrap_or_else(|| map_artifacts::DEFAULT_GRID_ID.to_owned());
                            let artifact = ArtifactRef::mesh_depth(&option.id, &grid);
                            let checked = selection.mesh_depth.contains(&option.id);
                            let value = selection_row(
                                ui,
                                game,
                                &artifact,
                                "Mesh Depth",
                                checked,
                                statuses,
                                mesh_depth_resolution,
                            );
                            toggle(selection, artifact, value);
                        }
                    });
                }
            }
        });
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
    let delete = ui.add_enabled(
        !busy && present,
        crate::ui_polish::danger_button("Delete\u{2026}"),
    );
    if busy {
        delete.disabled_hover_text_once("Wait for the current import to finish.");
    } else if !present {
        delete.disabled_hover_text_once("Nothing imported to delete.");
    } else if delete.clicked() {
        action = Some("delete");
    }
    action
}

fn panel_row(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    artifact: &ArtifactRef,
    label: &str,
    statuses: &Statuses,
    busy: bool,
    generate: bool,
) -> Option<Request> {
    let status = statuses.get(artifact);
    let ready = status.is_some_and(|status| status.ready);
    let present = status.is_some_and(|status| status.present);
    let (text, failed) = status_text(
        game,
        artifact,
        Some(statuses),
        crate::mesh_depth::DEFAULT_RESOLUTION,
    );
    let mut request = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        if failed {
            ui.colored_label(crate::ui_polish::RED(), "Failed Import");
        } else if ready {
            ui.weak(format!(
                "Imported, {}",
                size(status.map(|status| status.bytes).unwrap_or(0))
            ));
        } else {
            ui.weak(text);
        }
        if let Some(action) = action_buttons(ui, busy, ready, present, generate) {
            request = Some(Request::new(action, vec![artifact.clone()]));
        }
    });
    request
}

/// Import Data map artifact panel. Foreground requests open the
/// setup confirmation; background reimports confirm here, since
/// they start without the setup page.
pub fn panel(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    root: &Path,
    busy: bool,
    mesh_depth_enabled: bool,
) -> Option<Request> {
    trigger_migration(ui.ctx(), game, root);
    let statuses = cached_statuses(ui, game, root);
    let mut request = None;

    let background_id = ui.id().with("map_artifact_background");
    let mut background = ui
        .ctx()
        .data_mut(|data| data.get_temp::<bool>(background_id))
        .unwrap_or(false);
    ui.checkbox(&mut background, "Import in Background")
        .hover_text_once("Queue imports for this game and keep using any tab while they run.");
    ui.ctx()
        .data_mut(|data| data.insert_temp(background_id, background));

    let scope_id = ui.id().with("map_artifact_scope");
    let mut scope = ui
        .ctx()
        .data_mut(|data| data.get_temp::<String>(scope_id))
        .unwrap_or_else(|| "all".into());
    crate::ui_polish::button_group(ui, |ui| {
        egui::ComboBox::from_id_salt("map_artifact_scope")
            .selected_text(match scope.as_str() {
                "grids" => "Terrain Grids",
                "meshes" => "Terrain Mesh",
                "textures" => "Palette and Mappings",
                "mesh-depth" => "Mesh Depth",
                _ => "All Artifacts",
            })
            .show_ui(ui, |ui| {
                for (value, label) in [
                    ("all", "All Artifacts"),
                    ("grids", "Terrain Grids"),
                    ("meshes", "Terrain Mesh"),
                    ("textures", "Palette and Mappings"),
                ] {
                    ui.selectable_value(&mut scope, value.into(), label);
                }
                if mesh_depth_enabled {
                    ui.selectable_value(&mut scope, "mesh-depth".into(), "Mesh Depth");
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
                            _ => {
                                mesh_depth_enabled
                                    || status.artifact.kind != ArtifactKind::MeshDepth
                            }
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

    ui.strong("Texture Palette");
    if request.is_none() {
        request = panel_row(
            ui,
            game,
            &ArtifactRef::palette(),
            "Texture Palette",
            &statuses,
            busy,
            false,
        );
    }

    crate::ui_polish::collapsing_header(ui, "Terrain Grids")
        .id_salt("import-data-terrain-grids")
        .default_open(true)
        .show(ui, |ui| {
            for source in ["mini2", "full"] {
                let grids: Vec<_> = map_artifacts::grid_options(game)
                    .into_iter()
                    .filter(|option| option.source == source)
                    .collect();
                if grids.is_empty() {
                    continue;
                }
                ui.strong(map_artifacts::source_label(&grids[0]));
                for option in grids {
                    if request.is_some() {
                        break;
                    }
                    request = panel_row(
                        ui,
                        game,
                        &ArtifactRef::grid(&option.id),
                        &format!(
                            "{} Grid, {}",
                            map_artifacts::grid_cell_label(&option),
                            map_artifacts::raster_label(&option)
                        ),
                        &statuses,
                        busy,
                        false,
                    );
                }
            }
        });

    crate::ui_polish::collapsing_header(ui, "Terrain Mesh")
        .id_salt("import-data-terrain-mesh")
        .default_open(true)
        .show(ui, |ui| {
            for source in ["mini2", "full"] {
                let meshes: Vec<_> = map_artifacts::mesh_options(game)
                    .into_iter()
                    .filter(|option| option.source == source)
                    .collect();
                if meshes.is_empty() {
                    continue;
                }
                ui.strong(map_artifacts::source_label(&meshes[0]));
                for option in meshes {
                    if request.is_some() {
                        break;
                    }
                    let detail = map_artifacts::detail_label(&option);
                    request = panel_row(
                        ui,
                        game,
                        &ArtifactRef::mesh(&option.id),
                        &format!("{detail} Mesh"),
                        &statuses,
                        busy,
                        false,
                    );
                    if request.is_none() {
                        ui.indent(("panel-mapping", &option.id), |ui| {
                            request = panel_row(
                                ui,
                                game,
                                &ArtifactRef::mapping(&option.id),
                                &format!("{detail} Mapping"),
                                &statuses,
                                busy,
                                false,
                            );
                            if request.is_none() && mesh_depth_enabled {
                                // Pair with the ready same-source grid
                                // where possible, else the mesh's own
                                // grid as an auto prerequisite.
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
                                request = panel_row(
                                    ui,
                                    game,
                                    &ArtifactRef::mesh_depth(&option.id, &grid),
                                    "Mesh Depth",
                                    &statuses,
                                    busy,
                                    true,
                                );
                            }
                        });
                    }
                }
            }
        });

    // Background jobs start without the setup page, so a background
    // reimport confirms its dependents here first.
    let pending_id = ui.id().with("map_artifact_pending");
    let mut pending = ui
        .ctx()
        .data_mut(|data| data.get_temp::<Request>(pending_id));
    if let Some(new_request) = request.take() {
        if background && new_request.action == "reimport" {
            pending = Some(new_request);
        } else {
            let mut new_request = new_request;
            new_request.background = background && !new_request.is_delete();
            request = Some(new_request);
        }
    }
    if let Some(mut pending_request) = pending.clone() {
        let plan = map_artifacts::plan_import(
            &pending_request.artifacts,
            &statuses,
            pending_request.regenerate_dependents,
        );
        let mut confirmed = false;
        let mut cancelled = false;
        crate::ui_polish::dialog_window(
            ui.ctx(),
            "Reimport Map Artifacts?",
            None,
            crate::ui_polish::DialogOptions::default().anchor_center(),
            |ui| {
                for line in plan_lines(&plan, "reimport") {
                    ui.label(line);
                }
                if !plan.regenerate.is_empty() || !plan.affected.is_empty() {
                    ui.checkbox(
                        &mut pending_request.regenerate_dependents,
                        "Regenerate Dependents",
                    );
                }
                let (bytes, seconds, unknown) = plan_estimate(
                    game,
                    &plan,
                    &statuses,
                    "reimport",
                    crate::mesh_depth::DEFAULT_RESOLUTION,
                );
                ui.weak(if unknown {
                    format!(
                        "{}, Some Estimates Unknown",
                        crate::estimates::total_estimate(bytes, seconds)
                    )
                } else {
                    crate::estimates::total_estimate(bytes, seconds)
                });
                crate::ui_polish::button_group(ui, |ui| {
                    if ui.button("Cancel").clicked() {
                        cancelled = true;
                    }
                    if ui.button("Reimport").clicked() {
                        confirmed = true;
                    }
                });
            },
        );
        if confirmed {
            pending_request.background = true;
            request = Some(pending_request);
            pending = None;
        } else if cancelled {
            pending = None;
        } else {
            pending = Some(pending_request);
        }
    }
    ui.ctx()
        .data_mut(|data| data.insert_temp(pending_id, pending));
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
    fn panel_groups_artifacts_and_hides_mini2_for_below_zero() {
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
            "Texture Palette",
            "Terrain Grids",
            "Terrain Mesh",
            "Mini2 Scanner",
            "Full Terrain",
            "1 m Grid, 4096 × 4096",
            "1/2 m Mesh",
            "1/2 m Mapping",
            "Mesh Depth",
        ] {
            assert!(labels.iter().any(|label| label == expected), "{expected}");
        }
        assert!(!labels.iter().any(|label| label.contains("Full Mesh")));
        let bz = render(crate::game_profile::Game::BelowZero);
        assert!(!bz.iter().any(|label| label.contains("Mini2")));
        let _ = std::fs::remove_dir_all(root);
    }
}
