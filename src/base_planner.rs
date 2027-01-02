//! Habitat planning UI and persisted user plans. Imported game rules/geometry
//! are read-only; plans, checklists and operating assumptions are user data.
#[path = "base_planner_edit.rs"]
mod edit;
#[path = "base_planner_mcp.rs"]
mod mcp;
#[path = "base_planner_saves.rs"]
mod saves;
#[path = "base_planner_tracked.rs"]
mod tracked;
use crate::ui_polish::HoverTextOnce as _;
use tracked::Tracked;

use crate::base_planner_rules::{self as rules, Attachment, FreePlacement, Piece, Placement};
use crate::crafting_model::{Catalog, Checklist, Node, Plan as MaterialPlan};
use crate::map3d::planner::{Instance, View};
use eframe::{egui, glow};
use egui::{Color32, RichText};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::Arc,
};

type Dataset = rules::PreparedCatalogue;
fn full_daylight() -> f32 {
    1.
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Plan {
    placements: Tracked<Vec<Placement>>,
    attachments: Tracked<Vec<Attachment>>,
    /// Older Atlas plans default this to empty.
    #[serde(default)]
    free_placements: Tracked<Vec<FreePlacement>>,
    /// Retain unfinished partition plans without applying them to the base.
    disabled_partitions: Tracked<Vec<Attachment>>,
    depth: f32,
    /// Legacy plans without this field were made under the constructor's
    /// full-daylight assumption, so a missing value means 1.0, not the
    /// f32 default of 0.0. An explicit 0.0 is preserved.
    #[serde(default = "full_daylight")]
    daylight: f32,

    base_names: Tracked<BTreeMap<u64, String>>,
    gathered: Tracked<BTreeSet<String>>,
}
impl Default for Plan {
    fn default() -> Self {
        Self {
            placements: Default::default(),
            attachments: Default::default(),
            free_placements: Default::default(),
            disabled_partitions: Default::default(),
            depth: 0.,
            daylight: full_daylight(),
            base_names: Default::default(),
            gathered: Default::default(),
        }
    }
}
/// Counted recipes, pieces with no imported recipe, and total
/// construction time. Constructable builds at one second per
/// ingredient item in the piece's own recipe, so build time is the
/// direct ingredient count, not the expanded raw-material count.
/// A piece whose recipe is missing from the catalogue is reported
/// by name instead of vanishing from the materials list.
pub(super) fn material_counts<'a>(
    catalog: &Catalog,
    pieces: &(impl rules::PieceLookup + ?Sized),
    techs: impl Iterator<Item = &'a String>,
) -> (BTreeMap<String, u64>, BTreeMap<String, u64>, u64) {
    let mut selected = BTreeMap::new();
    let mut unknown = BTreeMap::new();
    let mut build_seconds = 0u64;
    for tech in techs {
        let Some(piece) = rules::find_piece(pieces, tech) else {
            *unknown.entry(tech.clone()).or_default() += 1;
            continue;
        };
        match catalog.items.get(&piece.recipe_id) {
            Some(recipe) => {
                *selected.entry(piece.recipe_id.clone()).or_default() += 1;
                build_seconds += recipe
                    .ingredients
                    .iter()
                    .map(|ingredient| ingredient.quantity)
                    .sum::<u64>();
            }
            None => {
                *unknown.entry(piece.display_label()).or_default() += 1;
            }
        }
    }
    (selected, unknown, build_seconds)
}

/// Load the planner workspace `(plan, next_id)`, validating the plan
/// exactly like a saved plan and repairing the ID allocator. A
/// semantically invalid workspace (duplicate IDs, missing parents,
/// oversized counts) is backed up and reported like a corrupt one,
/// never silently replaced and then checkpointed over. The third
/// return value blocks checkpointing when the invalid original
/// could not be backed up and must be left in place.
fn load_workspace(path: &Path) -> (Plan, u64, bool) {
    let invalid = |error: String| -> (Plan, u64, bool) {
        match crate::persistence::backup_unreadable(path) {
            Ok(backup) => {
                crate::persistence::notice(format!(
                    "The planner workspace {} is invalid ({error}). It was kept as {} and an empty workspace is being used, so nothing was overwritten.",
                    path.display(),
                    backup.display()
                ));
                (Plan::default(), 1, false)
            }
            Err(backup_error) => {
                crate::persistence::notice(format!(
                    "The planner workspace {} is invalid ({error}) and could not be backed up either ({backup_error}). It was left in place and workspace checkpointing is disabled for this session so it cannot be overwritten.",
                    path.display()
                ));
                (Plan::default(), 1, true)
            }
        }
    };
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (Plan::default(), 1, false);
        }
        Err(error) => return invalid(error.to_string()),
    };
    if !metadata.is_file() || metadata.len() > 64 * 1024 * 1024 {
        return invalid("not a regular file, or unexpectedly large".into());
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => return invalid(error.to_string()),
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(error) => return invalid(error.to_string()),
    };
    // Reject crafted component counts before deserialising clones.
    let Some(parts) = value.as_array().filter(|parts| parts.len() == 2) else {
        return invalid("not a [plan, next_id] workspace".into());
    };
    let count = |key: &str| {
        parts[0]
            .get(key)
            .and_then(|items| items.as_array())
            .map_or(0, Vec::len)
    };
    if count("placements")
        + count("attachments")
        + count("free_placements")
        + count("disabled_partitions")
        > saves::MAX_PLAN_COMPONENTS
    {
        return invalid("too many components".into());
    }
    let (plan, next_id): (Plan, u64) = match serde_json::from_value(value) {
        Ok(workspace) => workspace,
        Err(error) => return invalid(error.to_string()),
    };
    if let Err(error) = saves::validate(&plan) {
        return invalid(error);
    }
    if plan
        .base_names
        .keys()
        .any(|id| *id == 0 || *id > u64::MAX / 2)
    {
        return invalid("Invalid base name ID.".into());
    }
    // Repair the allocator: it must be past every live ID (and base
    // ID) and must not saturate into duplicates.
    let max_id = plan
        .placements
        .iter()
        .map(|piece| piece.id.max(piece.base_id))
        .chain(
            plan.attachments
                .iter()
                .chain(&plan.disabled_partitions)
                .map(|item| item.id),
        )
        .chain(
            plan.free_placements
                .iter()
                .map(|item| item.id.max(item.base_id)),
        )
        .chain(plan.base_names.keys().copied())
        .max()
        .unwrap_or(0);
    let repaired = if next_id == 0 || next_id <= max_id || next_id > u64::MAX / 2 {
        max_id + 1
    } else {
        next_id
    };
    if repaired != next_id {
        crate::persistence::notice(format!(
            "The planner workspace ID allocator was repaired from {next_id} to {repaired} so new pieces cannot reuse an existing ID."
        ));
    }
    (plan, repaired, false)
}

#[derive(Default)]
struct Branch {
    children: Vec<(String, Branch)>,
    pieces: Vec<usize>,
}
impl Branch {
    fn insert(&mut self, path: &[String], index: usize) {
        if path.is_empty() {
            self.pieces.push(index);
            return;
        }
        let i = if let Some(i) = self.children.iter().position(|(s, _)| s == &path[0]) {
            i
        } else {
            self.children.push((path[0].clone(), Branch::default()));
            self.children.len() - 1
        };
        self.children[i].1.insert(&path[1..], index);
    }
}
#[derive(Default)]
struct DerivedCache {
    geometry_key: Option<(u64, u64, u64)>,
    group_key: Option<u64>,
    summary_key: Option<(u64, u64, u64, u32, u32)>,
    curves_key: Option<(u64, u64, u64, u32, u32, u64)>,
    /// (selection hash, recoloured instances) – Arc so a frame with an
    /// unchanged selection clones a pointer, not every Instance/String.
    instances: Option<(u64, Arc<[Instance]>)>,
    groups: Option<Vec<(u64, Vec<u64>)>>,
    summary: Option<crate::base_planner_energy::Summary>,
    power_curves: Option<
        Vec<(
            String,
            crate::base_planner_energy::Summary,
            crate::base_planner_energy::Summary,
        )>,
    >,
}
/// One queued 3D export: the snapshot taken when Export 3D was
/// clicked, plus its destination once the picker returns one.
/// Exports queue instead of rejecting later clicks, so a second
/// base clicked while the first picker/export is active still
/// exports its own snapshot rather than the first base again.
struct PreparedModel {
    name: String,
    instances: Vec<Instance>,
    omitted: usize,
    path: Option<PathBuf>,
}
pub struct Planner {
    power_simulation: crate::planning::PowerSimulation,
    root: PathBuf,
    data: Dataset,
    catalog: Catalog,
    plan: Plan,
    selected: Option<u64>,
    selected_ids: BTreeSet<u64>,
    error: Option<String>,
    pub(crate) search: String,
    selected_piece: Option<String>,
    pub(crate) inspect: bool,
    yaw: u8,
    pub(crate) level: i32,
    pub(crate) show_ghost: bool,
    pub(crate) show_icons: bool,
    pub(crate) show_floor_plan: bool,
    pub(crate) ordered_removal: bool,
    floorplan_state: crate::base_floorplan::FloorplanState,
    /// Settings → Debug gate for the expanded floor plan's join
    /// toggles; set by the app each frame from persisted options.
    floorplan_debug_toggles: bool,
    view_path: PathBuf,
    pub(crate) material_steps: bool,
    material_key: Option<(u64, u64, u64)>,
    material_selected: BTreeMap<String, u64>,
    material_unknown: BTreeMap<String, u64>,
    material_build_seconds: u64,
    material_calculation: crate::crafting_model_cache::CalculationCache,
    material_checklist: std::cell::RefCell<crate::crafting_model_cache::ChecklistCache>,
    slot: usize,
    pub(crate) auto_slot: bool,
    free_rotation_step: f32,
    message: crate::ui_polish::TransientStatus,
    icons: crate::icon_cache::Cache,
    pub(crate) view: View,
    next_id: u64,
    workspace_path: PathBuf,
    /// Invalid workspace could not be backed up: never checkpoint over it.
    workspace_blocked: bool,
    /// Plan changed since the last workspace checkpoint; flushed
    /// debounced during editing and always on exit.
    workspace_pending: bool,
    workspace_last_checkpoint: Option<std::time::Instant>,
    dirty: bool,
    invalidated: bool,
    renaming_base: Option<(u64, String)>,
    confirm_remove_all: bool,
    catalog_open: BTreeSet<String>,
    library: saves::Library,
    model_picker: Option<std::sync::mpsc::Receiver<Result<Option<String>, String>>>,
    pending_models: VecDeque<PreparedModel>,
    share_picker: Option<std::sync::mpsc::Receiver<Result<Option<String>, String>>>,
    pending_shares: VecDeque<(String, Plan)>,
    /// Frozen whole-plan snapshots queued by Add to Map for the
    /// app to place on the 2D Map. Queued rather than placed
    /// here because the planner does not own the map.
    pending_map_snapshots: VecDeque<crate::map_screen::planner::MapPlanSnapshot>,
    model_export: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// Adjusted destination of the running export, reserved so a
    /// queued export cannot silently overwrite its result.
    active_model_destination: Option<PathBuf>,
    history: edit::History,
    derived: std::cell::RefCell<DerivedCache>,
    loaded: bool,
    pub(crate) left_panel: crate::ui_polish::HideablePanel,
    pub(crate) right_panel: crate::ui_polish::HideablePanel,
}
impl Planner {
    pub fn new(root: PathBuf, state_dir: PathBuf) -> Self {
        Self::with_loading(root, state_dir, true)
    }
    pub fn new_lazy(root: PathBuf, state_dir: PathBuf) -> Self {
        Self::with_loading(root, state_dir, false)
    }
    fn with_loading(root: PathBuf, state_dir: PathBuf, load: bool) -> Self {
        // The working plan autosaves to its own workspace file,
        // distinct from Saved Bases, and restores on launch.
        let workspace_path = state_dir.join("planner-workspace.json");
        let view_path = state_dir.join("planner-view.json");
        // Corrupt view options are backed up and reported, with
        // defaults used, never silently overwritten.
        let view_options = crate::persistence::load_state(&view_path, serde_json::Value::Null);
        let option_bool = |key: &str, default: bool| view_options[key].as_bool().unwrap_or(default);
        // Floor plan and interior default on; an explicitly
        // saved off from an earlier session still wins.
        let show_floor_plan = option_bool("show_floor_plan", true);
        let show_interior = option_bool("show_interior", true);
        // Ordered Removal defaults on: attached pieces must be
        // removed first, as in game, until the user opts out.
        let ordered_removal = option_bool("ordered_removal", true);
        let selected_level = view_options["selected_level"]
            .as_i64()
            .and_then(|level| i32::try_from(level).ok());
        let level = view_options["level"]
            .as_i64()
            .and_then(|level| i32::try_from(level).ok())
            .unwrap_or(0)
            .clamp(-100, 100);
        let yaw = view_options["yaw"].as_u64().unwrap_or(0) as u8 % 4;
        // Corrupt or invalid workspace is backed up and reported,
        // not silently replaced with an empty plan that
        // checkpointing then saves over.
        let (mut plan, next_id, workspace_blocked) = load_workspace(&workspace_path);
        // Fold any partitions suspended by an older build back
        // into ordinary attachments.
        saves::normalize_partitions(&mut plan);
        let message = crate::ui_polish::TransientStatus::default();
        let mut app = Self {
            power_simulation: Default::default(),
            view: View::new(root.clone()),
            root,
            data: Dataset::default(),
            catalog: Catalog {
                items: BTreeMap::new(),
            },
            plan,
            selected: None,
            selected_ids: Default::default(),
            error: None,
            search: String::new(),
            selected_piece: None,
            inspect: false,
            yaw,
            level,
            show_ghost: option_bool("show_ghost", true),
            show_icons: option_bool("show_icons", true),
            show_floor_plan,
            ordered_removal,
            floorplan_state: crate::base_floorplan::FloorplanState {
                selected_level,
                show_interior,
                ..Default::default()
            },
            floorplan_debug_toggles: false,
            view_path,
            material_steps: option_bool("material_steps", false),
            material_key: None,
            material_selected: Default::default(),
            material_unknown: Default::default(),
            material_build_seconds: 0,
            material_calculation: Default::default(),
            material_checklist: Default::default(),
            slot: 0,
            auto_slot: true,
            free_rotation_step: 15.0,
            message,
            icons: Default::default(),
            next_id,
            workspace_path,
            workspace_blocked,
            workspace_pending: false,
            workspace_last_checkpoint: None,
            dirty: false,
            invalidated: false,
            renaming_base: None,
            confirm_remove_all: false,
            catalog_open: Default::default(),
            library: saves::Library::new(state_dir.join("base-plans")),
            model_picker: None,
            pending_models: VecDeque::new(),
            share_picker: None,
            pending_shares: VecDeque::new(),
            pending_map_snapshots: VecDeque::new(),
            model_export: None,
            active_model_destination: None,
            history: edit::History::default(),
            derived: Default::default(),
            loaded: false,
            left_panel: crate::ui_polish::HideablePanel::new(
                crate::ui_polish::LIST_SIDEBAR.default,
            ),
            right_panel: crate::ui_polish::HideablePanel::new(
                crate::ui_polish::INSPECTOR_SIDEBAR.default,
            ),
        };
        app.view.textures = option_bool("base_textures", true);
        app.view.transparency = option_bool("transparency", true);
        if load {
            app.reload();
        }
        app
    }
    pub fn checkpoint_workspace(&mut self) -> Result<(), String> {
        if self.workspace_blocked {
            return Err(format!(
                "The invalid planner workspace {} was left in place and cannot be overwritten this session.",
                self.workspace_path.display()
            ));
        }
        self.workspace_last_checkpoint = Some(std::time::Instant::now());
        let result =
            crate::persistence::write_json(&self.workspace_path, &(&self.plan, self.next_id));
        if result.is_ok() {
            self.workspace_pending = false;
        }
        result
    }
    /// Autosave a changed working plan, debounced so a drag does
    /// not rewrite the workspace every frame. The first change
    /// after launch checkpoints immediately.
    pub(crate) fn flush_workspace_if_due(&mut self) {
        if !self.workspace_pending || self.workspace_blocked {
            return;
        }
        let due = self
            .workspace_last_checkpoint
            .is_none_or(|last| last.elapsed() >= std::time::Duration::from_secs(1));
        if due && let Err(error) = self.checkpoint_workspace() {
            crate::persistence::notice(format!(
                "The planner workspace could not be autosaved: {error}"
            ));
        }
    }
    /// Exit/game-switch checkpoint: always write the working
    /// plan and view options, even in a first session where no
    /// workspace file exists yet. Saved Bases are untouched.
    pub fn checkpoint_if_resumed(&mut self) {
        if !self.workspace_blocked {
            crate::persistence::save(&self.workspace_path, &(&self.plan, self.next_id));
            self.workspace_pending = false;
        }
        self.save_view_options();
    }
    pub fn ensure_loaded(&mut self) {
        if !self.loaded {
            self.reload();
        }
    }
    pub fn invalidate(&mut self) {
        self.loaded = false;
        self.invalidated = true;
    }
    /// Free invalidated planner GPU state now rather than on the
    /// next Base Planning paint, for the same unified-memory
    /// reason as the map viewer's `destroy_invalidated`.
    pub(crate) fn destroy_invalidated(&mut self, gl: &eframe::glow::Context) {
        if self.invalidated {
            self.view.invalidate(Some(gl));
            self.invalidated = false;
        }
    }
    pub fn reload(&mut self) {
        self.loaded = true;
        *self.derived.borrow_mut() = DerivedCache::default();
        self.icons.clear();
        self.material_key = None;
        self.material_calculation = Default::default();
        *self.material_checklist.borrow_mut() = Default::default();
        self.invalidated = true;
        // Split documents: catalogue pieces/recipes merged with
        // placement-rule pieces/rules by tech.
        let read_doc = |name: &str| {
            std::fs::read(self.root.join(name))
                .map_err(|e| e.to_string())
                .and_then(|b| {
                    if b.len() > 32 * 1024 * 1024 {
                        return Err("Base planner catalogue exceeds its supported size".into());
                    }
                    serde_json::from_slice::<serde_json::Value>(&b).map_err(|e| e.to_string())
                })
        };
        let result = read_doc("builder-catalogue.json")
            .and_then(|catalogue| Ok((catalogue, read_doc("placement-rules.json")?)))
            .and_then(|(catalogue, placement)| {
                rules::prepare_catalogue_documents(&catalogue, Some(&placement))
            })
            .and_then(|data| {
                if data.schema_version != 1 {
                    return Err("Unsupported base planner dataset".into());
                }
                let catalog = Catalog::parse(&data.recipes.to_string())?;
                Ok((data, catalog))
            });
        match result {
            Ok((data, catalog)) => {
                self.data = data;
                self.catalog = catalog;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }
    pub fn destroy(&mut self, gl: &glow::Context) {
        self.view.destroy(gl);
    }
    fn rotate_selection(&mut self) {
        if self.selected_piece.is_none()
            && self
                .plan
                .free_placements
                .iter()
                .any(|item| self.selected_ids.contains(&item.id))
        {
            self.rotate_free_selection([0.0, 1.0, 0.0], 90.0);
            return;
        }
        let count = self
            .selected_piece
            .as_deref()
            .and_then(|key| rules::find_piece(&self.data.pieces, key))
            .map(rules::rotation_count)
            .unwrap_or(4)
            .max(1);
        self.yaw = (self.yaw + 1) % count;
        if !self.auto_slot
            && self
                .selected_piece
                .as_deref()
                .and_then(|key| rules::find_piece(&self.data.pieces, key))
                .is_some_and(|piece| {
                    matches!(piece.occupancy.as_str(), "partition" | "partition_door")
                })
        {
            self.slot = self.slot / 4 * 4 + [0, 2, 1, 3][self.yaw as usize % 4];
        }
    }
    fn rotate_free_selection(&mut self, axis: [f32; 3], degrees: f32) {
        let rotation = rules::axis_angle_quaternion(axis, degrees);
        for item in &mut self.plan.free_placements {
            if self.selected_ids.contains(&item.id) {
                item.rotation = rules::multiply_quaternions(rotation, item.rotation);
            }
        }
        self.dirty = true;
    }
    fn free_for_base(&self, base_id: u64, members: &[u64]) -> Vec<FreePlacement> {
        let member_ids: BTreeSet<_> = members.iter().copied().collect();
        let member_bases: BTreeSet<_> = self
            .plan
            .placements
            .iter()
            .filter(|placement| member_ids.contains(&placement.id) && placement.base_id != 0)
            .map(|placement| placement.base_id)
            .collect();
        self.plan
            .free_placements
            .iter()
            .filter(|item| {
                item.base_id == base_id
                    || member_ids.contains(&item.base_id)
                    || member_bases.contains(&item.base_id)
            })
            .cloned()
            .collect()
    }
    fn id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }
    fn icon(&mut self, ui: &mut egui::Ui, piece: &Piece) {
        if !self.show_icons {
            return;
        }
        // Always allocate the slot, even without a usable icon, so
        // row text does not shift between pieces.
        let size = egui::vec2(crate::ui_polish::ICON_SLOT, crate::ui_polish::ICON_SLOT);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let path = Path::new(&piece.icon);
        if !piece.icon.is_empty()
            && (path.starts_with("base-planner-models") || path.starts_with("crafting-icons"))
            && ui.is_rect_visible(rect)
            && let Some(texture) = self.icons.get(ui.ctx(), &self.root, &piece.icon, 0)
        {
            crate::ui_polish::paint_icon_aspect(ui, &texture, rect);
        }
    }
    fn compact_cost(&self, piece: &Piece) -> String {
        self.catalog
            .items
            .get(&piece.recipe_id)
            .map(|recipe| {
                recipe
                    .ingredients
                    .iter()
                    .map(|i| {
                        format!(
                            "{}x {}",
                            crate::format::grouped(i.quantity),
                            crate::identifiers::tech_label(
                                self.catalog
                                    .items
                                    .get(&i.item)
                                    .map(|i| i.name.as_str())
                                    .unwrap_or(&i.item),
                                &i.item,
                            )
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_else(|| "No imported recipe".into())
    }
    fn row(&mut self, ui: &mut egui::Ui, index: usize, interior: bool) {
        let piece = self.data.pieces[index].clone();
        let active = self.selected_piece.as_deref() == Some(piece.key());
        // Tightest spacing token, matching other list rows: the
        // catalogue/interior rows carry icon + two text lines already.
        // The whole row selects, not just the name; the interior
        // Add button inside keeps its own click.
        let estimated_height = crate::ui_polish::ICON_SLOT
            + crate::ui_polish::SPACE_XS * 2.0
            + if interior {
                ui.spacing().interact_size.y + ui.spacing().item_spacing.y
            } else {
                0.0
            };
        let (_, row_response) = crate::ui_polish::selectable_frame_clickable(
            ui,
            ("base-piece-row", index, interior),
            active,
            Color32::TRANSPARENT,
            crate::ui_polish::SPACE_XS,
            estimated_height,
            |ui| {
                // Icon slot centred against the measured text block,
                // left-aligned with the same padding in every row.
                let available = ui.available_width();
                let icon = if self.show_icons {
                    crate::ui_polish::ICON_SLOT
                } else {
                    0.0
                };
                let text_width = (available - icon - ui.spacing().item_spacing.x).max(0.0);
                let cost = self.compact_cost(&piece);
                let integrity =
                    crate::base_planner_energy::piece_integrity(&self.data.rules, &piece);
                // Base Planning is the one screen where names cut off
                // with an ellipsis instead of wrapping: the integrity
                // value is a separate right-aligned box on the name
                // line, so the name reserves its width first and the
                // box itself never wraps or drops to a second line.
                // That also caps the row's minimum width at the panel
                // width, so dragging the panel narrow cannot snap it
                // back to the content width.
                let integrity_text = (integrity != 0.).then(|| format!("{integrity:+.2}"));
                let integrity_width = integrity_text
                    .as_deref()
                    .map(|text| crate::ui_polish::value_box_width(ui, text).min(text_width))
                    .unwrap_or(0.0);
                let name_width = (text_width
                    - integrity_width
                    - if integrity_width > 0.0 {
                        ui.spacing().item_spacing.x
                    } else {
                        0.0
                    })
                .max(0.0);
                let name_height = crate::ui_polish::row_height(ui);
                let mut text_height = name_height
                    + ui.spacing().item_spacing.y
                    + crate::ui_polish::wrapped_text_height(
                        ui,
                        RichText::new(&cost).small().into(),
                        text_width,
                        egui::TextStyle::Small,
                    );
                if piece.mesh.is_empty() {
                    text_height += ui.spacing().item_spacing.y
                        + crate::ui_polish::wrapped_text_height(
                            ui,
                            RichText::new("No imported model available").small().into(),
                            text_width,
                            egui::TextStyle::Small,
                        );
                }
                crate::ui_polish::centered_row(ui, available, icon.max(text_height), |ui| {
                    self.icon(ui, &piece);
                    ui.vertical(|ui| {
                        ui.set_width(text_width);
                        ui.set_max_width(text_width);
                        crate::ui_polish::centered_row(ui, text_width, name_height, |ui| {
                            let name = piece.display_label();
                            crate::ui_polish::truncated_label(
                                ui,
                                name_width,
                                if active {
                                    RichText::new(&name).strong()
                                } else {
                                    RichText::new(&name)
                                },
                                &name,
                            );
                            if let Some(text) = &integrity_text {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        crate::ui_polish::value_box(
                                            ui,
                                            text,
                                            if integrity > 0. {
                                                crate::ui_polish::GREEN()
                                            } else {
                                                crate::ui_polish::RED()
                                            },
                                            "Integrity",
                                            integrity_width,
                                        );
                                    },
                                );
                            }
                        });
                        ui.add(
                            egui::Label::new(crate::ui_polish::wrapped_list_text(
                                ui,
                                RichText::new(&cost)
                                    .small()
                                    .color(crate::ui_polish::MUTED()),
                                text_width,
                                egui::TextStyle::Small,
                            ))
                            .wrap_mode(egui::TextWrapMode::Extend)
                            .halign(egui::Align::Min),
                        );
                        if piece.mesh.is_empty() {
                            ui.weak(RichText::new("No imported model available").small());
                        }
                    });
                });
                if interior {
                    let parent = self.selected;
                    let target_slot = self.component_slot(&piece, parent);
                    let allowed = parent
                        .ok_or_else(|| "Select a base piece".to_string())
                        .and_then(|id| {
                            rules::interior_allowed(
                                &self.data.pieces,
                                &self.plan.placements,
                                &self.plan.attachments,
                                id,
                                &piece,
                                target_slot,
                            )
                        });
                    let button = ui.add_enabled(allowed.is_ok(), egui::Button::new("Add"));
                    if button.clicked()
                        && let Some(parent) = parent
                    {
                        self.add_attachment(parent, &piece, target_slot);
                    }
                    if let Err(reason) = allowed {
                        button.disabled_hover_text_once(reason);
                    }
                }
            },
        );
        if row_response.clicked() {
            if self.selected_piece.as_deref() != Some(piece.key()) {
                self.auto_slot = true;
                self.slot = 0;
            }
            self.selected_piece = Some(piece.key().into());
            self.yaw %= rules::rotation_count(&piece).max(1);
            self.inspect = false;
            self.message.clear();
        }
    }
    fn categories(&mut self, ui: &mut egui::Ui, branch: &Branch, path: &str, interior: bool) {
        // Open-set model: a catalog search forces groups open without
        // touching the set, so clearing it restores them exactly.
        // Groups are closed by default; the catalog itself is the
        // primary list.
        let searching = !interior && !crate::ui_polish::normalised_query(&self.search).is_empty();
        for (name, child) in &branch.children {
            let key = format!("base/{path}/{name}/{interior}");
            let open = searching || self.catalog_open.contains(&key);
            let header = crate::ui_polish::collapsing_header(ui, name)
                .id_salt(&key)
                .open(Some(open))
                .show(ui, |ui| {
                    self.categories(ui, child, &format!("{path}/{name}"), interior)
                });
            if header.header_response.clicked() && !searching {
                if open {
                    self.catalog_open.remove(&key);
                } else {
                    self.catalog_open.insert(key);
                }
            }
        }
        for &index in &branch.pieces {
            ui.push_id((index, interior), |ui| self.row(ui, index, interior));
        }
    }
    fn component_slot(&self, piece: &Piece, parent: Option<u64>) -> Option<usize> {
        let parent = parent?;
        let owner = self
            .plan
            .placements
            .iter()
            .find(|p| p.id == parent)
            .and_then(|p| rules::find_piece(&self.data.pieces, &p.tech))?;
        let count = rules::slot_count(owner, piece);
        if count == 0 {
            return None;
        }
        let manual = !self.auto_slot
            && (self.selected_piece.as_deref() == Some(piece.key())
                || self.selected_piece.is_none()
                    && matches!(piece.occupancy.as_str(), "wall" | "bulkhead" | "console"));
        if manual {
            return Some(self.slot);
        }
        (0..count).find(|slot| {
            rules::interior_allowed(
                &self.data.pieces,
                &self.plan.placements,
                &self.plan.attachments,
                parent,
                piece,
                Some(*slot),
            )
            .is_ok()
        })
    }
    fn add_attachment(&mut self, parent: u64, piece: &Piece, slot: Option<usize>) {
        match rules::interior_allowed(
            &self.data.pieces,
            &self.plan.placements,
            &self.plan.attachments,
            parent,
            piece,
            slot,
        ) {
            Ok(()) => {
                let id = self.id();
                self.plan.attachments.push(Attachment {
                    id,
                    parent_id: parent,
                    tech: piece.key().into(),
                    wall_slot: slot,
                    temperature: 25.,
                    charging: crate::base_planner_energy::is_charger(piece.key()),
                    ..Default::default()
                });
                self.select_components(std::iter::once(id).collect(), false, Some(parent));
                self.dirty = true;
                self.message.clear();
            }
            Err(e) => self.message.set(e),
        }
    }
    fn descendants(&self, id: u64) -> BTreeSet<u64> {
        std::iter::once(id)
            .chain(
                self.plan
                    .attachments
                    .iter()
                    .filter(|a| a.parent_id == id)
                    .map(|a| a.id),
            )
            .collect()
    }
    fn select_components(&mut self, ids: BTreeSet<u64>, extend: bool, context: Option<u64>) {
        if !extend {
            self.selected_ids.clear();
        }
        if extend && ids.iter().all(|id| self.selected_ids.contains(id)) {
            self.selected_ids.retain(|id| !ids.contains(id));
        } else {
            self.selected_ids.extend(ids);
        }
        self.selected = context;
        self.dirty = true;
    }
    /// List entries toggle independently; new placements still select normally.
    fn toggle_list_components(&mut self, ids: BTreeSet<u64>, extend: bool, context: Option<u64>) {
        if !ids.is_empty() && ids.iter().all(|id| self.selected_ids.contains(id)) {
            self.selected_ids.retain(|id| !ids.contains(id));
            self.selected = None;
            self.dirty = true;
        } else {
            self.select_components(ids, extend, context);
        }
    }
    fn remove_components(&mut self, ids: &BTreeSet<u64>) -> bool {
        // Ordered Removal on keeps the game's attached-first
        // requirement; off expands the set to everything that
        // would block, recursively, so one removal (and one undo
        // step) takes the piece and its attachments together.
        let expanded;
        let ids = if self.ordered_removal {
            ids
        } else {
            expanded = rules::removal_cascade(
                &self.data.pieces,
                &self.plan.placements,
                &self.plan.attachments,
                ids,
            );
            &expanded
        };
        if let Some(blocker) = rules::deconstruction_blocker(
            &self.data.pieces,
            &self.plan.placements,
            &self.plan.attachments,
            ids,
        ) {
            self.message.set(blocker);
            return false;
        }
        // Removing every structural placement of a base removes its
        // free placements too; removing one room does not.
        let removed_bases: BTreeSet<u64> =
            self.plan
                .placements
                .iter()
                .filter(|p| ids.contains(&p.id))
                .map(|p| if p.base_id == 0 { p.id } else { p.base_id })
                .filter(|base_id| {
                    !self.plan.placements.iter().any(|p| {
                        !ids.contains(&p.id) && (p.base_id == *base_id || p.id == *base_id)
                    })
                })
                .collect();
        self.plan.placements.retain(|p| !ids.contains(&p.id));
        self.plan
            .attachments
            .retain(|a| !ids.contains(&a.id) && !ids.contains(&a.parent_id));
        self.plan
            .free_placements
            .retain(|item| !ids.contains(&item.id) && !removed_bases.contains(&item.base_id));
        self.plan
            .disabled_partitions
            .retain(|a| !ids.contains(&a.id) && !ids.contains(&a.parent_id));
        // Clear selection entries for everything that went,
        // including cascaded attachments and free placements of a
        // fully removed base, not just the requested ids.
        let remaining: BTreeSet<u64> = self
            .plan
            .placements
            .iter()
            .map(|p| p.id)
            .chain(self.plan.attachments.iter().map(|a| a.id))
            .chain(self.plan.free_placements.iter().map(|item| item.id))
            .chain(self.plan.disabled_partitions.iter().map(|a| a.id))
            .collect();
        self.selected_ids.retain(|id| remaining.contains(id));
        if self.selected.is_some_and(|id| !remaining.contains(&id)) {
            self.selected = None;
        }
        self.dirty = true;
        true
    }
    fn remove(&mut self, id: u64) {
        self.remove_components(&std::iter::once(id).collect());
    }
    fn remove_selected(&mut self) -> bool {
        self.remove_components(&self.selected_ids.clone())
    }
    /// Derived geometry and totals depend on plan content, never on camera pose.
    /// Collection versions detect edits from every panel without scanning plan records.
    fn sync_derived(&self) {
        let mut cache = self.derived.borrow_mut();
        let geometry = (
            self.plan.placements.version(),
            self.plan.attachments.version(),
            self.plan.free_placements.version(),
        );
        let summary = (
            geometry.0,
            geometry.1,
            geometry.2,
            self.plan.depth.to_bits(),
            self.plan.daylight.to_bits(),
        );
        let curves = (
            summary.0,
            summary.1,
            summary.2,
            summary.3,
            summary.4,
            self.plan.base_names.version(),
        );
        if cache.geometry_key != Some(geometry) {
            cache.geometry_key = Some(geometry);
            cache.instances = None;
        }
        if cache.group_key != Some(geometry.0) {
            cache.group_key = Some(geometry.0);
            cache.groups = None;
        }
        if cache.summary_key != Some(summary) {
            cache.summary_key = Some(summary);
            cache.summary = None;
        }
        if cache.curves_key != Some(curves) {
            cache.curves_key = Some(curves);
            cache.power_curves = None;
        }
    }

    fn base_groups(&self) -> Vec<(u64, Vec<u64>)> {
        self.sync_derived();
        if let Some(groups) = &self.derived.borrow().groups {
            return groups.clone();
        }
        let groups = saves::groups(&self.plan, &self.data.pieces);
        self.derived.borrow_mut().groups = Some(groups.clone());
        groups
    }
    pub fn share_plan(&self) -> serde_json::Value {
        let mut p = self.plan.clone();
        p.gathered.clear();
        serde_json::to_value(p).unwrap_or_default()
    }
    pub fn check_shared(&self, value: &serde_json::Value) -> Result<serde_json::Value, String> {
        let plan: Plan = serde_json::from_value(value.clone())
            .map_err(|e| format!("Invalid base design: {e}"))?;
        saves::validate(&plan)?;
        if saves::component_count(&plan) > saves::MAX_PLAN_COMPONENTS {
            return Err("Base design contains too many pieces.".into());
        }
        // Free placements are arbitrary placed items (a doll,
        // a dropped tool), not builder catalogue pieces, so
        // they never block loading a saved base.
        for tech in plan
            .placements
            .iter()
            .map(|p| &p.tech)
            .chain(plan.attachments.iter().map(|p| &p.tech))
        {
            if rules::find_piece(&self.data.pieces, tech).is_none() {
                return Err(format!(
                    "Import matching Base Planning data before loading {tech}."
                ));
            }
        }
        serde_json::to_value(plan).map_err(|e| e.to_string())
    }
    /// Adopt a scored site's depth and daylight factor without
    /// touching placed pieces. Plans carry no world location, so
    /// this is the whole handoff; it is one undoable edit.
    pub fn open_at_site(&mut self, depth: f32, daylight: Option<f32>) {
        self.ensure_loaded();
        let before = self.plan.clone();
        if depth.is_finite() {
            self.plan.depth = depth.clamp(0., 2000.);
        }
        if let Some(daylight) = daylight.filter(|v| v.is_finite()) {
            self.plan.daylight = daylight.clamp(0., 1.);
        }
        if self.plan.depth != before.depth || self.plan.daylight != before.daylight {
            self.dirty = true;
            self.record_edit(before);
        }
    }
    /// Global-search catalogue rows: (key, label, category path,
    /// interior). Empty when Base Planning data is not imported.
    pub(crate) fn floorplan_show_interior(&self) -> bool {
        self.floorplan_state.show_interior
    }
    pub(crate) fn set_floorplan_show_interior(&mut self, value: bool) {
        self.floorplan_state.show_interior = value;
        self.save_view_options();
    }
    pub(crate) fn set_floorplan_debug_toggles(&mut self, value: bool) {
        self.floorplan_debug_toggles = value;
        if !value {
            self.floorplan_state.reset_join_debug_toggles();
        }
    }
    fn view_options_value(&self) -> serde_json::Value {
        serde_json::json!({
            "show_floor_plan": self.show_floor_plan,
            "show_interior": self.floorplan_state.show_interior,
            "selected_level": self.floorplan_state.selected_level,
            "level": self.level,
            "yaw": self.yaw,
            "show_ghost": self.show_ghost,
            "show_icons": self.show_icons,
            "base_textures": self.view.textures,
            "transparency": self.view.transparency,
            "material_steps": self.material_steps,
            "ordered_removal": self.ordered_removal,
        })
    }
    fn save_view_options(&self) {
        crate::persistence::save(&self.view_path, &self.view_options_value());
    }
    pub(crate) fn set_show_floor_plan(&mut self, value: bool) {
        self.show_floor_plan = value;
        self.save_view_options();
    }
    pub(crate) fn set_ordered_removal(&mut self, value: bool) {
        self.ordered_removal = value;
        self.save_view_options();
    }
    pub(crate) fn rotate(&mut self) {
        self.rotate_selection();
    }
    pub(crate) fn search_pieces(&mut self) -> Vec<(String, String, Vec<String>, bool)> {
        self.ensure_loaded();
        if self.error.is_some() {
            return Vec::new();
        }
        self.data
            .pieces
            .iter()
            .map(|piece| {
                (
                    piece.key().to_owned(),
                    piece.display_label(),
                    piece.category.clone(),
                    piece.is_interior(),
                )
            })
            .collect()
    }
    /// Select one catalogue piece for placement, as clicking its
    /// catalogue row does, and reveal it in the catalogue.
    pub(crate) fn place_piece(&mut self, key: &str) -> bool {
        self.ensure_loaded();
        let Some(piece) = rules::find_piece(&self.data.pieces, key).cloned() else {
            return false;
        };
        if self.selected_piece.as_deref() != Some(piece.key()) {
            self.auto_slot = true;
            self.slot = 0;
        }
        self.selected_piece = Some(piece.key().into());
        self.yaw %= rules::rotation_count(&piece).max(1);
        self.inspect = false;
        self.message.clear();
        self.search = piece.name.clone();
        self.left_panel.open = true;
        if piece.is_interior() {
            self.right_panel.open = true;
        }
        true
    }
    pub(crate) fn plan_depth(&self) -> f32 {
        self.plan.depth
    }
    pub(crate) fn plan_daylight(&self) -> f32 {
        self.plan.daylight
    }
    pub fn load_shared(&mut self, value: serde_json::Value, replace: bool) -> Result<(), String> {
        self.ensure_loaded();
        let checked = self.check_shared(&value)?;
        if !replace
            && saves::component_count(&self.plan)
                + checked["placements"].as_array().map(Vec::len).unwrap_or(0)
                + checked["attachments"].as_array().map(Vec::len).unwrap_or(0)
                + checked["free_placements"]
                    .as_array()
                    .map(Vec::len)
                    .unwrap_or(0)
                + checked["disabled_partitions"]
                    .as_array()
                    .map(Vec::len)
                    .unwrap_or(0)
                > saves::MAX_PLAN_COMPONENTS
        {
            return Err("The combined base plan would exceed 50,000 pieces.".into());
        }
        let plan =
            serde_json::from_value(checked).map_err(|e| format!("Invalid base design: {e}"))?;
        let before = self.plan.clone();
        self.apply_saved_plan(plan, replace)?;
        self.record_edit(before);
        Ok(())
    }
    fn instances_for_plan(&mut self, plan: &Plan) -> (Vec<Instance>, usize) {
        let current = std::mem::replace(&mut self.plan, plan.clone());
        let instances = self.build_instances();
        self.plan = current;
        let represented: BTreeSet<u64> = instances.iter().map(|i| i.id).collect();
        let omitted = plan
            .placements
            .iter()
            .map(|p| p.id)
            .chain(
                plan.attachments
                    .iter()
                    .filter(|a| {
                        !(matches!(a.tech.as_str(), "BasePartition" | "BasePartitionDoor")
                            && represented.contains(&a.parent_id))
                    })
                    .map(|a| a.id),
            )
            .chain(plan.free_placements.iter().map(|item| item.id))
            .filter(|id| !represented.contains(id))
            .count()
            + plan.disabled_partitions.len();
        (instances, omitted)
    }
    fn prepare_model_export(
        &mut self,
        name: String,
        plan: &Plan,
        path: Option<PathBuf>,
    ) -> Result<PreparedModel, String> {
        self.ensure_loaded();
        if self.error.is_some() {
            return Err("Import Base Planning data before exporting a model.".into());
        }
        let mut plan = plan.clone();
        saves::normalize_partitions(&mut plan);
        let (instances, omitted) = self.instances_for_plan(&plan);
        if instances.iter().all(|i| i.mesh.is_empty()) {
            return Err("This base has no modelled pieces to export.".into());
        }
        Ok(PreparedModel {
            name,
            instances,
            omitted,
            path,
        })
    }
    /// Why `candidate` cannot be queued: its adjusted `.glb`
    /// destination is already reserved by the running or a queued
    /// export, or it adjusts onto an existing file that no save
    /// dialog confirmed replacing.
    fn model_destination_conflict(&self, candidate: &Path) -> Option<String> {
        let destination = crate::map3d::base_export::glb_destination(candidate);
        let reserved = self
            .active_model_destination
            .iter()
            .chain(
                self.pending_models
                    .iter()
                    .filter_map(|prepared| prepared.path.as_ref()),
            )
            .any(|path| crate::map3d::base_export::glb_destination(path) == destination);
        if reserved {
            return Some(format!(
                "{} is already the destination of a queued or running export.",
                destination.display()
            ));
        }
        if destination != candidate && std::fs::symlink_metadata(&destination).is_ok() {
            return Some(format!(
                "{} already exists. Choose that .glb filename directly to confirm replacing it.",
                destination.display()
            ));
        }
        None
    }
    /// Start the picker or writer for the head of the export queue
    /// when neither is active. Each queued snapshot keeps its own
    /// name, instances and destination, in click order.
    fn pump_model_exports(&mut self, ctx: &egui::Context) {
        if self.model_picker.is_some() || self.model_export.is_some() {
            return;
        }
        let Some(front) = self.pending_models.front() else {
            return;
        };
        if front.path.is_none() {
            self.model_picker = Some(crate::dialogs::spawn(
                crate::dialogs::Kind::SaveModel(front.name.clone()),
                ctx.clone(),
            ));
            return;
        }
        let prepared = self.pending_models.pop_front().unwrap();
        self.start_model_export(ctx, prepared);
    }
    fn start_model_export(&mut self, ctx: &egui::Context, prepared: PreparedModel) {
        let PreparedModel {
            name,
            instances,
            omitted,
            path,
        } = prepared;
        let path = path.expect("queued export starts only with a destination");
        self.active_model_destination = Some(crate::map3d::base_export::glb_destination(&path));
        let root = self.root.clone();
        self.message.set_persistent("Exporting 3D model…");
        self.model_export = Some(crate::worker::spawn(ctx.clone(), move || {
            let stats = crate::map3d::base_export::write_glb(&root, &name, &instances, &path)?;
            let omitted = omitted + stats.skipped;
            let mut message = format!(
                "Exported {} pieces ({} meshes, {} textures) to {}.",
                stats.pieces,
                stats.meshes,
                stats.textures,
                stats.path.file_name().unwrap_or_default().to_string_lossy()
            );
            if omitted > 0 {
                message.push_str(&format!(
                    " {omitted} piece{} had no modelled position and {} omitted.",
                    if omitted == 1 { "" } else { "s" },
                    if omitted == 1 { "was" } else { "were" }
                ));
            }
            Ok(message)
        }));
    }
    fn begin_model_export(&mut self, ctx: &egui::Context, name: String, plan: &Plan) {
        match self.prepare_model_export(name, plan, None) {
            Ok(prepared) => {
                self.pending_models.push_back(prepared);
                self.pump_model_exports(ctx);
            }
            Err(error) => self.message.set(error),
        }
    }
    pub fn export_shared_model(
        &mut self,
        ctx: &egui::Context,
        name: String,
        value: serde_json::Value,
        path: PathBuf,
    ) -> Result<(), String> {
        if let Some(conflict) = self.model_destination_conflict(&path) {
            return Err(conflict);
        }
        self.ensure_loaded();
        let checked = self.check_shared(&value)?;
        let plan: Plan =
            serde_json::from_value(checked).map_err(|e| format!("Invalid base design: {e}"))?;
        let prepared = self.prepare_model_export(name, &plan, Some(path))?;
        self.pending_models.push_back(prepared);
        self.pump_model_exports(ctx);
        Ok(())
    }
    /// Share one base as an individual .atlasplan file through a
    /// save dialogue. No upload: the file is written locally only.
    fn begin_share(&mut self, ctx: &egui::Context, name: String, plan: Plan) {
        self.pending_shares.push_back((name, plan));
        self.pump_shares(ctx);
    }
    fn pump_shares(&mut self, ctx: &egui::Context) {
        if self.share_picker.is_some() {
            return;
        }
        let Some((name, _)) = self.pending_shares.front() else {
            return;
        };
        self.share_picker = Some(crate::dialogs::spawn(
            crate::dialogs::Kind::SavePlanNamed(name.clone()),
            ctx.clone(),
        ));
    }
    fn poll_shares(&mut self, ctx: &egui::Context) {
        if let Some(result) = crate::worker::poll(&mut self.share_picker) {
            match result.map_err(str::to_owned).and_then(|r| r) {
                Ok(Some(path)) => {
                    if let Some((name, plan)) = self.pending_shares.pop_front() {
                        let mut shared = crate::companion_model::SharedPlan::empty(name.clone());
                        shared.base = serde_json::to_value(&plan).ok();
                        let message = shared
                            .encode()
                            .and_then(|bytes| {
                                crate::persistence::write_bytes(Path::new(&path), &bytes)
                            })
                            .map(|()| format!("Shared {name} to {path}."))
                            .unwrap_or_else(|error| error);
                        self.message.set(message);
                    }
                }
                Ok(None) => {
                    self.pending_shares.pop_front();
                }
                Err(error) => {
                    self.pending_shares.pop_front();
                    self.message.set(error);
                }
            }
            self.pump_shares(ctx);
        }
        if self.share_picker.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    pub fn poll_model_export(&mut self, ctx: &egui::Context) -> Option<String> {
        self.poll_shares(ctx);
        if let Some(result) = crate::worker::poll(&mut self.model_picker) {
            match result.map_err(str::to_owned).and_then(|r| r) {
                Ok(Some(path)) => {
                    let path = PathBuf::from(path);
                    // The front export has no destination yet, so
                    // any reservation found belongs to another
                    // queued/running export.
                    if let Some(conflict) = self.model_destination_conflict(&path) {
                        self.pending_models.pop_front();
                        self.message.set(conflict);
                    } else if let Some(front) = self.pending_models.front_mut() {
                        front.path = Some(path);
                    }
                }
                // Cancelling drops only this queued export; later
                // queued bases still get their picker and export.
                Ok(None) => {
                    self.pending_models.pop_front();
                }
                Err(error) => {
                    self.pending_models.pop_front();
                    self.message.set(error);
                }
            }
            self.pump_model_exports(ctx);
        }
        if self.model_picker.is_some()
            || self.model_export.is_some()
            || !self.pending_models.is_empty()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        let result = crate::worker::poll(&mut self.model_export)?;
        self.active_model_destination = None;
        let message = match result.map_err(str::to_owned).and_then(|r| r) {
            Ok(message) => message,
            Err(error) => error,
        };
        self.message.set(message.clone());
        self.pump_model_exports(ctx);
        Some(message)
    }
    pub(crate) fn summary(&self) -> crate::base_planner_energy::Summary {
        self.sync_derived();
        if let Some(summary) = &self.derived.borrow().summary {
            return summary.clone();
        }
        let summary = crate::base_planner_energy::totals_with_free(
            &self.data.rules,
            &self.data.pieces,
            &self.plan.placements,
            &self.plan.attachments,
            &self.plan.free_placements,
            self.plan.depth,
            self.plan.daylight,
        );
        self.derived.borrow_mut().summary = Some(summary.clone());
        summary
    }
    fn power_curves(
        &self,
    ) -> Vec<(
        String,
        crate::base_planner_energy::Summary,
        crate::base_planner_energy::Summary,
    )> {
        self.sync_derived();
        if let Some(curves) = &self.derived.borrow().power_curves {
            return curves.clone();
        }
        let mut curves = vec![];
        for (id, members) in self.base_groups() {
            let ids: BTreeSet<_> = members.iter().copied().collect();
            let placed: Vec<_> = self
                .plan
                .placements
                .iter()
                .filter(|p| ids.contains(&p.id))
                .cloned()
                .collect();
            let attachments: Vec<_> = self
                .plan
                .attachments
                .iter()
                .filter(|a| ids.contains(&a.parent_id))
                .cloned()
                .collect();
            let free_placements = self.free_for_base(id, &members);
            let compute = |sun| {
                crate::base_planner_energy::totals_with_free(
                    &self.data.rules,
                    &self.data.pieces,
                    &placed,
                    &attachments,
                    &free_placements,
                    self.plan.depth,
                    sun,
                )
            };
            curves.push((
                self.plan
                    .base_names
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| format!("Base {id}")),
                compute(0.),
                compute(self.plan.daylight),
            ));
        }
        self.derived.borrow_mut().power_curves = Some(curves.clone());
        curves
    }
    /// Name width for a nested piece/attachment row whose square
    /// Remove button must sit flush at the row's right edge (the
    /// panel's standard padding/scrollbar inset is already outside
    /// `available_width`). Reserving anything wider than the icon
    /// itself leaves the bin floating short of the edge.
    fn nested_piece_name_width(ui: &egui::Ui) -> f32 {
        (ui.available_width() - crate::ui_polish::base_icon_size(ui) - ui.spacing().item_spacing.x)
            .max(0.0)
    }

    /// One planned-piece row: selectable truncated name plus the
    /// square Remove button flush at the right edge. Returns true
    /// when Remove was clicked.
    fn planned_piece_row(
        &mut self,
        ui: &mut egui::Ui,
        id: u64,
        name: &str,
        ids: &BTreeSet<u64>,
    ) -> bool {
        let mut remove_clicked = false;
        ui.horizontal_top(|ui| {
            if crate::ui_polish::selectable_row_sized(
                ui,
                self.selected_ids.contains(&id),
                name,
                name,
                Self::nested_piece_name_width(ui),
                None,
            )
            .clicked()
            {
                self.selected_piece = None;
                self.inspect = true;
                self.toggle_list_components(ids.clone(), ui.input(|i| i.modifiers.shift), Some(id));
            }
            if crate::ui_polish::base_icon_button(
                ui,
                crate::ui_polish::BaseIcon::Remove,
                "Remove Piece",
            )
            .clicked()
            {
                remove_clicked = true;
            }
        });
        remove_clicked
    }
    fn component_tree(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.weak(format!(
                "{} pieces",
                self.plan.placements.len()
                    + self.plan.attachments.len()
                    + self.plan.free_placements.len()
            ));
        });
        ui.add_space(crate::ui_polish::SPACE_XS);
        let remove_all = ui.add_enabled(
            !self.plan.placements.is_empty() || !self.plan.free_placements.is_empty(),
            crate::ui_polish::danger_button("Remove All\u{2026}"),
        );
        if self.plan.placements.is_empty() && self.plan.free_placements.is_empty() {
            remove_all.disabled_hover_text_once("The plan is already empty.");
        } else if remove_all.clicked() {
            self.confirm_remove_all = true;
        }
        if self.confirm_remove_all {
            // Whole-plan destructive action: confirm first. The edit is
            // still recorded in history, so Ctrl/Cmd+Z undoes it.
            let pieces = self.plan.placements.len()
                + self.plan.attachments.len()
                + self.plan.free_placements.len();
            match crate::ui_polish::confirm_window(
                ui.ctx(),
                "Remove All Pieces?",
                &format!(
                    "Remove all {pieces} pieces from the current plan? You can undo this with Ctrl/Cmd+Z."
                ),
                "Remove All",
            ) {
                Some(true) => {
                    self.confirm_remove_all = false;
                    self.plan.placements.clear();
                    self.plan.attachments.clear();
                    self.plan.free_placements.clear();
                    self.plan.disabled_partitions.clear();
                    self.selected_ids.clear();
                    self.selected = None;
                    self.plan.base_names.clear();
                    self.dirty = true;
                }
                Some(false) => self.confirm_remove_all = false,
                None => {}
            }
        }
        ui.separator();
        let groups = self.base_groups();
        let mut remove = BTreeSet::new();
        let mut grouped_free = BTreeSet::new();
        for (index, (base_id, members)) in groups.into_iter().enumerate() {
            let name = self
                .plan
                .base_names
                .get(&base_id)
                .cloned()
                .unwrap_or_else(|| format!("Base {}", index + 1));
            let free = self.free_for_base(base_id, &members);
            grouped_free.extend(free.iter().map(|item| item.id));
            let ids: BTreeSet<_> = members
                .iter()
                .flat_map(|id| self.descendants(*id))
                .chain(free.iter().map(|item| item.id))
                .collect();
            let selected = !ids.is_empty() && ids.iter().all(|id| self.selected_ids.contains(id));
            let mut base_header =
                crate::ui_polish::CollapsingCustomHeader::new(ui, ("planned-base", base_id), true);
            base_header.show_header(ui, |ui| {
                ui.horizontal_top(|ui| {
                    let icon = crate::ui_polish::row_height(ui).max(28.);
                    let reserved = icon * 5.0 + ui.spacing().item_spacing.x * 5.0;
                    if crate::ui_polish::selectable_row_sized(
                        ui,
                        selected,
                        &name,
                        &name,
                        (ui.available_width() - reserved).max(0.),
                        None,
                    )
                    .clicked()
                    {
                        self.selected_piece = None;
                        self.inspect = true;
                        self.toggle_list_components(
                            ids.clone(),
                            ui.input(|i| i.modifiers.shift),
                            members.first().copied(),
                        );
                    }
                    use crate::ui_polish::BaseIcon;
                    if crate::ui_polish::base_icon_button(ui, BaseIcon::Rename, "Rename Base")
                        .clicked()
                    {
                        self.renaming_base = Some((base_id, name.clone()));
                    }
                    if crate::ui_polish::base_icon_button(ui, BaseIcon::Save, "Save Base").clicked()
                    {
                        let snapshot = self.snapshot(Some(&members));
                        self.library.begin_save(name.clone(), snapshot);
                    }
                    if crate::ui_polish::base_icon_button(ui, BaseIcon::Share, "Share Base")
                        .clicked()
                    {
                        let snapshot = self.snapshot(Some(&members));
                        let ctx = ui.ctx().clone();
                        self.begin_share(&ctx, name.clone(), snapshot);
                    }
                    if crate::ui_polish::base_icon_button(ui, BaseIcon::Export3d, "Export 3D")
                        .clicked()
                    {
                        let snapshot = self.snapshot(Some(&members));
                        let ctx = ui.ctx().clone();
                        self.begin_model_export(&ctx, name.clone(), &snapshot);
                    }
                    if crate::ui_polish::base_icon_button(ui, BaseIcon::Remove, "Remove Base")
                        .clicked()
                    {
                        remove.extend(ids.clone());
                    }
                });
                false
            });
            base_header.body(ui, |ui| {
                for id in members {
                    let Some(placement) = self.plan.placements.iter().find(|p| p.id == id).cloned()
                    else {
                        continue;
                    };
                    let name = rules::find_piece(&self.data.pieces, &placement.tech)
                        .map(|p| p.display_label())
                        .unwrap_or_else(|| {
                            crate::identifiers::tech_label(&placement.tech, &placement.tech)
                        });
                    let children: Vec<_> = self
                        .plan
                        .attachments
                        .iter()
                        .filter(|a| a.parent_id == id)
                        .map(|a| (a.id, a.tech.clone()))
                        .collect();
                    let ids = self.descendants(id);
                    if children.is_empty() {
                        // No child components: plain row, no arrow.
                        // The empty collapsing slot is preserved so
                        // the name aligns with collapsible siblings
                        // and the bin stays flush right.
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.allocate_exact_size(
                                egui::vec2(
                                    crate::ui_polish::COLLAPSING_INDENT,
                                    crate::ui_polish::row_height(ui),
                                ),
                                egui::Sense::hover(),
                            );
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing = crate::ui_polish::ITEM_SPACING;
                                ui.set_width(ui.available_width().max(0.0));
                                if self.planned_piece_row(ui, id, &name, &ids) {
                                    remove.insert(id);
                                }
                            });
                        });
                        continue;
                    }
                    let mut piece_header = crate::ui_polish::CollapsingCustomHeader::new(
                        ui,
                        ("planned-piece", id),
                        false,
                    );
                    piece_header.show_header(ui, |ui| {
                        if self.planned_piece_row(ui, id, &name, &ids) {
                            remove.insert(id);
                        }
                        false
                    });
                    piece_header.body(ui, |ui| {
                        for (child, tech) in children {
                            let name = rules::find_piece(&self.data.pieces, &tech)
                                .map(|p| p.display_label())
                                .unwrap_or_else(|| crate::identifiers::tech_label(&tech, &tech));
                            ui.horizontal_top(|ui| {
                                if crate::ui_polish::selectable_row_sized(
                                    ui,
                                    self.selected_ids.contains(&child),
                                    &name,
                                    &name,
                                    Self::nested_piece_name_width(ui),
                                    None,
                                )
                                .clicked()
                                {
                                    self.selected_piece = None;
                                    self.inspect = true;
                                    self.toggle_list_components(
                                        std::iter::once(child).collect(),
                                        ui.input(|i| i.modifiers.shift),
                                        Some(id),
                                    );
                                }
                                if crate::ui_polish::base_icon_button(
                                    ui,
                                    crate::ui_polish::BaseIcon::Remove,
                                    "Remove Piece",
                                )
                                .clicked()
                                {
                                    remove.insert(child);
                                }
                            });
                        }
                    });
                }
                for item in &free {
                    let name = rules::find_piece(&self.data.pieces, &item.tech)
                        .map(|p| p.display_label())
                        .unwrap_or_else(|| crate::identifiers::tech_label(&item.tech, &item.tech));
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.allocate_exact_size(
                            egui::vec2(
                                crate::ui_polish::COLLAPSING_INDENT,
                                crate::ui_polish::row_height(ui),
                            ),
                            egui::Sense::hover(),
                        );
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing = crate::ui_polish::ITEM_SPACING;
                            ui.set_width(ui.available_width().max(0.0));
                            if self.planned_piece_row(
                                ui,
                                item.id,
                                &name,
                                &std::iter::once(item.id).collect(),
                            ) {
                                remove.insert(item.id);
                            }
                        });
                    });
                }
            });
        }
        for item in self.plan.free_placements.clone() {
            if grouped_free.contains(&item.id) {
                continue;
            }
            let name = rules::find_piece(&self.data.pieces, &item.tech)
                .map(|p| p.display_label())
                .unwrap_or_else(|| crate::identifiers::tech_label(&item.tech, &item.tech));
            if self.planned_piece_row(ui, item.id, &name, &std::iter::once(item.id).collect()) {
                remove.insert(item.id);
            }
        }
        if !remove.is_empty() {
            self.remove_components(&remove);
        }
    }
    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((id, mut name)) = self.renaming_base.clone() else {
            return;
        };
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        crate::ui_polish::dialog_window(
            ctx,
            "Rename Base",
            Some(&mut open),
            crate::ui_polish::DialogOptions::default().id("planner-rename-base"),
            |ui| {
                ui.add(egui::TextEdit::singleline(&mut name).char_limit(100));
                crate::ui_polish::button_group(ui, |ui| {
                    cancel = ui.button("Cancel").clicked();
                    let save_button =
                        ui.add_enabled(!name.trim().is_empty(), egui::Button::new("Save"));
                    if name.trim().is_empty() {
                        save_button.disabled_hover_text_once("Enter a name first.");
                    } else {
                        save = save_button.clicked();
                    }
                });
            },
        );
        if save && !name.trim().is_empty() {
            self.plan.base_names.insert(id, name.trim().into());
            self.dirty = true;
        }
        self.renaming_base = if !open || save || cancel {
            None
        } else {
            Some((id, name))
        };
    }
    fn materials(&mut self, ui: &mut egui::Ui) {
        let key = (
            self.plan.placements.version(),
            self.plan.attachments.version(),
            self.plan.free_placements.version(),
        );
        if self.material_key != Some(key) {
            let (selected, unknown, build_seconds) = material_counts(
                &self.catalog,
                &self.data.pieces,
                self.plan
                    .placements
                    .iter()
                    .map(|p| &p.tech)
                    .chain(self.plan.attachments.iter().map(|p| &p.tech))
                    .chain(self.plan.free_placements.iter().map(|p| &p.tech)),
            );
            self.material_selected = selected;
            self.material_unknown = unknown;
            self.material_build_seconds = build_seconds;
            self.material_key = Some(key);
        }
        let mut plan = MaterialPlan {
            selected: self.material_selected.clone(),
            gathered: (*self.plan.gathered).clone(),
        };
        crate::ui_polish::button_group(ui, |ui| {
            ui.selectable_value(&mut self.material_steps, false, "Hierarchy");
            ui.selectable_value(&mut self.material_steps, true, "Steps");
        });
        let calculation =
            match self
                .material_calculation
                .get(&self.catalog, &plan, &BTreeMap::new(), 0, false)
            {
                Ok(value) => value,
                Err(error) => {
                    crate::ui_polish::error_label(ui, error);
                    return;
                }
            };
        self.material_checklist
            .borrow_mut()
            .refresh(&self.catalog, &calculation, &plan.gathered);
        let nodes = &calculation.nodes;
        if nodes.is_empty() && self.material_unknown.is_empty() {
            crate::ui_polish::empty_state(ui, "No base pieces.");
        }
        if self.material_build_seconds > 0 {
            ui.weak(format!(
                "Build Time \u{2013} {}",
                crate::format::duration_short(self.material_build_seconds as f64)
            ));
        }
        if self.material_steps {
            let levels = &calculation.levels;
            let highest = levels.keys().max().copied().unwrap_or(0);
            for (level, items) in levels.iter().rev() {
                for (id, count) in items {
                    ui.horizontal(|ui| {
                        ui.add_space((highest - level) as f32 * 12.);
                        let remaining = self
                            .material_checklist
                            .borrow()
                            .remaining_levels
                            .get(level)
                            .and_then(|entries| entries.get(id))
                            .copied()
                            .unwrap_or(*count);
                        self.material_check(ui, &calculation, &mut plan, id, remaining, *count);
                    });
                }
            }
        } else {
            for (i, node) in nodes.iter().enumerate() {
                self.material_tree(ui, &calculation, &mut plan, node, &i.to_string(), false);
            }
        }
        // Same spare total as Crafting, at the bottom of both the
        // Hierarchy and Steps views: batch-recipe output left over
        // after every piece is accounted for.
        if !nodes.is_empty() {
            crate::crafting_model_cache::spare_items_ui(
                ui,
                &self.catalog,
                &calculation,
                crate::crafting_model_cache::base_planner_spare_items_id(),
            );
        }
        for (name, count) in &self.material_unknown {
            ui.weak(format!(
                "No Imported Recipe \u{2013} {}",
                crate::format::quantity(name, *count)
            ));
        }
        if *self.plan.gathered != plan.gathered {
            self.plan.gathered = plan.gathered.into();
            self.dirty = true;
        }
    }
    /// One material checklist row, with the same top-down deduction
    /// semantics as the crafting screen: checked and struck through only
    /// at zero remaining, and toggling only this item's own mark.
    fn material_check(
        &self,
        ui: &mut egui::Ui,
        calculation: &Arc<crate::crafting_model_cache::Calculation>,
        plan: &mut MaterialPlan,
        id: &str,
        remaining: u64,
        total: u64,
    ) {
        let explicit = plan.gathered.contains(id);
        let mut checked = total > 0 && remaining == 0;
        let name = crate::identifiers::tech_label(
            self.catalog
                .items
                .get(id)
                .map(|p| p.name.as_str())
                .unwrap_or(id),
            id,
        );
        let text = RichText::new(crate::format::quantity(&name, remaining)).color(if checked {
            crate::ui_polish::MUTED()
        } else {
            ui.visuals().text_color()
        });
        let text = if checked { text.strikethrough() } else { text };
        if crate::ui_polish::checkbox_row(ui, &mut checked, text)
            .hover_text_once(crate::format::checkoff_hover(
                explicit,
                total > 0 && remaining == 0,
            ))
            .changed()
        {
            plan.set_checked(id, checked);
            self.material_checklist.borrow_mut().refresh(
                &self.catalog,
                calculation,
                &plan.gathered,
            );
        }
    }
    fn material_tree(
        &self,
        ui: &mut egui::Ui,
        calculation: &Arc<crate::crafting_model_cache::Calculation>,
        plan: &mut MaterialPlan,
        node: &Node,
        path: &str,
        ancestor_covered: bool,
    ) {
        // Deducted only when this occurrence or an ancestor in this
        // branch is checked; shared ingredients keep other branches' counts.
        let covered = Checklist::occurrence_covered(&node.id, &plan.gathered, ancestor_covered);
        let remaining = if covered { 0 } else { node.quantity };
        if node.children.is_empty() {
            self.material_check(ui, calculation, plan, &node.id, remaining, node.quantity);
            return;
        }
        let mut header =
            crate::ui_polish::CollapsingCustomHeader::new(ui, ("base-material", path), true);
        header.show_header(ui, |ui| {
            self.material_check(ui, calculation, plan, &node.id, remaining, node.quantity);
            false
        });
        header.body(ui, |ui| {
            for (i, child) in node.children.iter().enumerate() {
                self.material_tree(
                    ui,
                    calculation,
                    plan,
                    child,
                    &format!("{path}/{i}"),
                    covered,
                );
            }
        });
    }
    fn interior_panel(&mut self, ui: &mut egui::Ui) {
        let Some(parent) = self
            .selected
            .and_then(|id| self.plan.placements.iter().find(|p| p.id == id))
            .cloned()
        else {
            crate::ui_polish::empty_detail_state(ui, "No base piece selected.");
            return;
        };
        let Some(owner) = rules::find_piece(&self.data.pieces, &parent.tech).cloned() else {
            return;
        };
        ui.strong(owner.display_label());
        if !owner.is_cell() || owner.cell_type == "Foundation" {
            ui.weak("This piece has no interior.");
            return;
        }
        let component = self
            .selected_piece
            .as_ref()
            .and_then(|key| rules::find_piece(&self.data.pieces, key))
            .filter(|p| p.is_interior())
            .cloned();
        let count = component
            .as_ref()
            .map(|p| rules::slot_count(&owner, p))
            .unwrap_or_else(|| rules::wall_count(&owner));
        if count > 0 {
            self.slot = self.slot.min(count - 1);
            let label = |slot| {
                component
                    .as_ref()
                    .map(|p| rules::slot_label(&owner, p, slot))
                    .unwrap_or_else(|| format!("Wall {}", slot + 1))
            };
            crate::ui_polish::combo_box(
                ui,
                "base-component-slot",
                if self.auto_slot {
                    "Placement: Automatic".into()
                } else {
                    label(self.slot)
                },
                |ui| {
                    ui.selectable_value(&mut self.auto_slot, true, "Automatic")
                        .hover_text_once("Use the first available slot.");
                    for slot in 0..count {
                        let allowed = component.as_ref().map(|p| {
                            rules::interior_allowed(
                                &self.data.pieces,
                                &self.plan.placements,
                                &self.plan.attachments,
                                parent.id,
                                p,
                                Some(slot),
                            )
                        });
                        let caption = if allowed.as_ref().is_some_and(|result| result.is_err()) {
                            format!("{}, unavailable", label(slot))
                        } else {
                            label(slot)
                        };
                        let response =
                            ui.selectable_label(!self.auto_slot && self.slot == slot, caption);
                        if response.clicked() {
                            self.slot = slot;
                            self.auto_slot = false;
                            if component.as_ref().is_some_and(|piece| {
                                matches!(piece.occupancy.as_str(), "partition" | "partition_door")
                            }) {
                                self.yaw = [0, 2, 1, 3][slot % 4];
                            }
                        }
                        if let Some(Err(reason)) = allowed {
                            response.hover_text_once(reason);
                        }
                    }
                },
            );
        }
        let mut remove = None;
        for attachment in self
            .plan
            .attachments
            .iter()
            .filter(|a| a.parent_id == parent.id)
        {
            ui.push_id(attachment.id, |ui| {
                ui.horizontal_top(|ui| {
                    let name = rules::find_piece(&self.data.pieces, &attachment.tech)
                        .map(|p| p.display_label())
                        .unwrap_or_else(|| {
                            crate::identifiers::tech_label(&attachment.tech, &attachment.tech)
                        });
                    let width = Self::nested_piece_name_width(ui);
                    crate::ui_polish::list_label(ui, width, egui::RichText::new(&name), &name);
                    if crate::ui_polish::base_icon_button(
                        ui,
                        crate::ui_polish::BaseIcon::Remove,
                        "Remove Piece",
                    )
                    .clicked()
                    {
                        remove = Some(attachment.id);
                    }
                });
            });
        }
        if let Some(id) = remove {
            self.plan.attachments.retain(|a| a.id != id);
            self.dirty = true;
        }
        ui.separator();
        let mut tree = Branch::default();
        for (i, p) in self
            .data
            .pieces
            .iter()
            .enumerate()
            .filter(|(_, p)| p.is_interior() && Self::catalog_piece_visible(p))
        {
            if p.allowed_on.is_empty()
                || p.allowed_on
                    .iter()
                    .any(|v| v == owner.key() || v == &owner.cell_type)
            {
                tree.insert(&p.category, i);
            }
        }
        self.categories(ui, &tree, "interior", true);
    }
    fn right(&mut self, ui: &mut egui::Ui) {
        crate::ui_polish::resizable_section(
            ui,
            "base-components",
            "Base Components",
            crate::ui_polish::SECTION_HEIGHT_MD,
            crate::ui_polish::SECTION_MIN_HEIGHT,
            |ui| self.component_tree(ui),
        );
        crate::ui_polish::resizable_section(
            ui,
            "base-interior",
            "Interior",
            crate::ui_polish::SECTION_HEIGHT_MD,
            crate::ui_polish::SECTION_MIN_HEIGHT,
            |ui| self.interior_panel(ui),
        );
        crate::ui_polish::resizable_section(
            ui,
            "base-materials",
            "Materials",
            crate::ui_polish::SECTION_HEIGHT_MD,
            crate::ui_polish::SECTION_MIN_HEIGHT,
            |ui| self.materials(ui),
        );
        crate::ui_polish::resizable_section(
            ui,
            "base-structural",
            "Structural Integrity",
            crate::ui_polish::SECTION_HEIGHT_SM,
            crate::ui_polish::SECTION_MIN_HEIGHT,
            |ui| {
                self.dirty |= crate::ui_polish::slider(
                    ui,
                    egui::Slider::new(&mut self.plan.depth, 0.0..=2000.0)
                        .text("Base Depth")
                        .suffix(" m"),
                    "Base Depth",
                    "2000 m",
                )
                .changed();
                let summary = self.summary();
                crate::ui_polish::card(ui, |ui| {
                    crate::ui_polish::stat(
                        ui,
                        "Total Integrity",
                        format!("{:.2}", summary.integrity + 0.),
                        if summary.integrity >= 0. {
                            crate::ui_polish::GREEN()
                        } else {
                            crate::ui_polish::RED()
                        },
                    );
                });
                if summary.networks.len() > 1 {
                    for (i, network) in summary.networks.iter().enumerate() {
                        ui.colored_label(
                            if network.integrity >= 0. {
                                crate::ui_polish::MUTED()
                            } else {
                                crate::ui_polish::RED()
                            },
                            format!(
                                "Base {}, {} pieces, {:.2} integrity",
                                i + 1,
                                network.members.len(),
                                network.integrity
                            ),
                        );
                    }
                }
                if !summary.integrity_known {
                    ui.weak("Some pieces have no imported integrity rule.");
                }
            },
        );
        crate::ui_polish::resizable_section(
            ui,
            "base-energy",
            "Energy",
            crate::ui_polish::SECTION_HEIGHT_LG,
            crate::ui_polish::SECTION_MIN_HEIGHT,
            |ui| {
                self.dirty |= crate::ui_polish::slider(
                    ui,
                    egui::Slider::new(&mut self.plan.daylight, 0.0..=1.0).text("Sunlight"),
                    "Sunlight",
                    "1.00",
                )
                .changed();
                if self.data.rules["energy"]["room_power_control"].as_bool() == Some(true) {
                    let control_room = self
                        .plan
                        .placements
                        .iter()
                        .any(|p| p.tech == "BaseControlRoom");
                    ui.add_enabled_ui(control_room, |ui| {
                        crate::ui_polish::collapsing_header(ui, "Room Power").show(ui, |ui| {
                            for index in 0..self.plan.placements.len() {
                                let placement = &self.plan.placements[index];
                                let Some(piece) =
                                    rules::find_piece(&self.data.pieces, &placement.tech)
                                else {
                                    continue;
                                };
                                if !piece.is_cell()
                                    || matches!(
                                        piece.cell_type.as_str(),
                                        "Foundation"
                                            | "RechargePlatform"
                                            | "ControlRoom"
                                            | "ControlRoomRotated"
                                    )
                                {
                                    continue;
                                }
                                let mut powered = !placement.unpowered;
                                if ui
                                    .push_id(placement.id, |ui| {
                                        ui.checkbox(
                                            &mut powered,
                                            format!("{}: {}", piece.display_label(), placement.id),
                                        )
                                    })
                                    .inner
                                    .changed()
                                {
                                    self.plan.placements[index].unpowered = !powered;
                                    self.dirty = true;
                                }
                            }
                        });
                    });
                    if !control_room {
                        ui.weak("No Control Room")
                            .hover_text_once("Add a Control Room to plan room power settings.");
                    }
                }
                // Thermal output still depends on the chosen environment;
                // charging and scanning always use their active consumption.
                for index in 0..self.plan.placements.len() {
                    let piece = &self.plan.placements[index];
                    if crate::base_planner_energy::is_vehicle_charger(&piece.tech) {
                        let mut capacity = piece.charging_capacity.unwrap_or(0.0);
                        let changed = ui
                            .push_id((piece.id, "vehicle-capacity"), |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label("Vehicle Battery")
                                        .hover_text_once("Charging vehicle battery capacity.");
                                    ui.add(
                                        egui::DragValue::new(&mut capacity)
                                            .range(0.0..=10_000.0)
                                            .speed(10.0)
                                            .suffix(" energy"),
                                    )
                                    .changed()
                                })
                                .inner
                            })
                            .inner;
                        if changed {
                            self.plan.placements[index].charging_capacity =
                                (capacity > 0.0).then_some(capacity);
                            self.dirty = true;
                        }
                    }
                    let piece = &self.plan.placements[index];
                    if crate::base_planner_energy::is_thermal(&piece.tech) {
                        let name = rules::find_piece(&self.data.pieces, &piece.tech)
                            .map(|p| p.display_label())
                            .unwrap_or_else(|| {
                                crate::identifiers::tech_label(&piece.tech, &piece.tech)
                            });
                        let mut temperature = piece.temperature;
                        let changed = ui
                            .push_id(piece.id, |ui| {
                                ui.label(&name);
                                crate::ui_polish::slider(
                                    ui,
                                    egui::Slider::new(&mut temperature, 0.0..=100.0)
                                        .text("Temperature")
                                        .suffix(" °C"),
                                    "Temperature",
                                    "100 °C",
                                )
                                .changed()
                            })
                            .inner;
                        if changed {
                            self.plan.placements[index].temperature = temperature;
                            self.dirty = true;
                        }
                    }
                }
                for index in 0..self.plan.attachments.len() {
                    let piece = &self.plan.attachments[index];
                    if crate::base_planner_energy::is_thermal(&piece.tech) {
                        let name = rules::find_piece(&self.data.pieces, &piece.tech)
                            .map(|p| p.display_label())
                            .unwrap_or_else(|| {
                                crate::identifiers::tech_label(&piece.tech, &piece.tech)
                            });
                        let mut temperature = piece.temperature;
                        let changed = ui
                            .push_id(piece.id, |ui| {
                                ui.label(&name);
                                crate::ui_polish::slider(
                                    ui,
                                    egui::Slider::new(&mut temperature, 0.0..=100.0)
                                        .text("Thermal plant temperature")
                                        .suffix(" °C"),
                                    "Thermal plant temperature",
                                    "100 °C",
                                )
                                .changed()
                            })
                            .inner;
                        if changed {
                            self.plan.attachments[index].temperature = temperature;
                            self.dirty = true;
                        }
                    }
                }
                // Reactor fuel: chosen fuel and loaded count drive
                // endurance at full output and fuel depletion in the
                // day/night simulation. Unset fuel keeps the labelled
                // fuelled assumption.
                {
                    let planning_data = crate::planning::load(&self.root, ui.ctx());
                    for index in 0..self.plan.attachments.len() {
                        let kind = match self.plan.attachments[index].tech.as_str() {
                            "BaseBioReactor" => "bioreactor",
                            "BaseNuclearReactor" => "nuclear",
                            _ => continue,
                        };
                        let attachment = self.plan.attachments[index].clone();
                        let name = rules::find_piece(&self.data.pieces, &attachment.tech)
                            .map(|p| p.display_label())
                            .unwrap_or_else(|| {
                                crate::identifiers::tech_label(&attachment.tech, &attachment.tech)
                            });
                        let mut fuels: Vec<(String, f64)> = planning_data
                            .fuels
                            .get(kind)
                            .map(|fuels| {
                                fuels
                                    .iter()
                                    .map(|(tech, energy)| (tech.clone(), *energy))
                                    .collect()
                            })
                            .unwrap_or_default();
                        fuels.sort_by(|a, b| b.1.total_cmp(&a.1));
                        ui.push_id((attachment.id, "fuel"), |ui| {
                            ui.label(&name);
                            if fuels.is_empty() {
                                ui.weak("Fuel Values – Import Tools Data");
                            } else {
                                let selected = if attachment.fuel.is_empty() {
                                    "Not Set".to_owned()
                                } else {
                                    planning_data.display_name(&attachment.fuel)
                                };
                                let mut chosen: Option<String> = None;
                                crate::ui_polish::combo_box(
                                    ui,
                                    (attachment.id, "fuel-choice"),
                                    selected,
                                    |ui| {
                                        if ui
                                            .selectable_label(attachment.fuel.is_empty(), "Not Set")
                                            .clicked()
                                        {
                                            chosen = Some(String::new());
                                        }
                                        for (tech, energy) in &fuels {
                                            let label = format!(
                                                "{} – {}",
                                                planning_data.display_name(tech),
                                                crate::format::power(*energy)
                                            );
                                            if ui
                                                .selectable_label(&attachment.fuel == tech, label)
                                                .clicked()
                                            {
                                                chosen = Some(tech.clone());
                                            }
                                        }
                                    },
                                );
                                if let Some(fuel) = chosen {
                                    self.plan.attachments[index].fuel = fuel;
                                    self.dirty = true;
                                }
                                let mut items = self.plan.attachments[index].fuel_items;
                                if ui
                                    .horizontal(|ui| {
                                        ui.label("Fuel Items");
                                        ui.add(
                                            egui::DragValue::new(&mut items)
                                                .range(0..=100_000)
                                                .speed(1.0),
                                        )
                                        .changed()
                                    })
                                    .inner
                                {
                                    self.plan.attachments[index].fuel_items = items;
                                    self.dirty = true;
                                }
                                let attachment = &self.plan.attachments[index];
                                let energy = fuels
                                    .iter()
                                    .find(|(tech, _)| tech == &attachment.fuel)
                                    .map(|(_, energy)| *energy);
                                let rate = self.data.rules["energy"][kind]["rate"]
                                    .as_f64()
                                    .filter(|rate| *rate > 0.);
                                match (energy, rate) {
                                    (Some(energy), Some(rate)) if attachment.fuel_items > 0 => {
                                        ui.weak(format!(
                                            "Fuel – {}, {} at Full Output",
                                            crate::format::quantity(
                                                &planning_data.display_name(&attachment.fuel),
                                                attachment.fuel_items as u64,
                                            ),
                                            crate::format::duration_short(
                                                energy * attachment.fuel_items as f64 / rate,
                                            )
                                        ));
                                    }
                                    _ => {
                                        ui.weak("Fuel – Not Set");
                                    }
                                }
                            }
                        });
                    }
                }
                for index in 0..self.plan.free_placements.len() {
                    let piece = &self.plan.free_placements[index];
                    if crate::base_planner_energy::is_thermal(&piece.tech) {
                        let name = rules::find_piece(&self.data.pieces, &piece.tech)
                            .map(|p| p.display_label())
                            .unwrap_or_else(|| {
                                crate::identifiers::tech_label(&piece.tech, &piece.tech)
                            });
                        let mut temperature = piece.temperature;
                        let changed = ui
                            .push_id(piece.id, |ui| {
                                ui.label(&name);
                                crate::ui_polish::slider(
                                    ui,
                                    egui::Slider::new(&mut temperature, 0.0..=100.0)
                                        .text("Thermal plant temperature")
                                        .suffix(" °C"),
                                    "Thermal plant temperature",
                                    "100 °C",
                                )
                                .changed()
                            })
                            .inner;
                        if changed {
                            self.plan.free_placements[index].temperature = temperature;
                            self.dirty = true;
                        }
                    }
                }
                let summary = self.summary();
                crate::ui_polish::card(ui, |ui| {
                    crate::ui_polish::stat(
                        ui,
                        "Production",
                        crate::format::power_rate(summary.production),
                        crate::ui_polish::GREEN(),
                    );
                    crate::ui_polish::stat(
                        ui,
                        "Consumption",
                        crate::format::power_rate(summary.consumption),
                        crate::ui_polish::GOLD(),
                    );
                    crate::ui_polish::stat(
                        ui,
                        "Capacity",
                        crate::format::power(summary.capacity),
                        crate::ui_polish::ACCENT(),
                    );
                    ui.separator();
                    crate::ui_polish::stat(
                        ui,
                        "Balance",
                        crate::format::power_rate_signed(summary.production - summary.consumption),
                        if summary.production >= summary.consumption {
                            crate::ui_polish::GREEN()
                        } else {
                            crate::ui_polish::RED()
                        },
                    );
                });
                let curves = self.power_curves();
                self.power_simulation
                    .ui(ui, &crate::planning::load(&self.root, ui.ctx()), &curves);
                for unknown in &summary.unknown {
                    ui.weak(unknown);
                }
                if !summary.assumptions.is_empty() {
                    crate::ui_polish::collapsing_header(ui, "Calculation Basis")
                        .id_salt("power-calculation-basis")
                        .show(ui, |ui| {
                            for basis in &summary.assumptions {
                                ui.weak(basis);
                            }
                        });
                }
            },
        );
    }
    /// WaterPark centre-cell mask for a room placement, as in
    /// Base.GetLargeRoomWaterParks (bits over centre cells 1..=4);
    /// a multipurpose room tank is simply mask 1.
    fn tank_mask(&self, placement: &Placement) -> u8 {
        let Some(owner) = rules::find_piece(&self.data.pieces, &placement.tech) else {
            return 0;
        };
        let mut mask = 0u8;
        for a in self
            .plan
            .attachments
            .iter()
            .filter(|a| a.parent_id == placement.id && a.tech == "BaseWaterPark")
        {
            let Some(piece) = rules::find_piece(&self.data.pieces, &a.tech) else {
                continue;
            };
            for cell in rules::component_cells(owner, piece, a.wall_slot.unwrap_or(0)) {
                let index = if owner.cell_type == "LargeRoomRotated" {
                    cell[2]
                } else {
                    cell[0]
                };
                if (1..=4).contains(&index) {
                    mask |= 1 << (index - 1);
                } else if owner.cell_type == "Room" {
                    mask |= 1;
                }
            }
        }
        mask
    }
    fn stacked_room(&self, placement: &Placement, direction: f32) -> Option<&Placement> {
        let owner = rules::find_piece(&self.data.pieces, &placement.tech)?;
        self.plan.placements.iter().find(|other| {
            other.id != placement.id
                && (other.position[0] - placement.position[0]).abs() < 0.1
                && (other.position[2] - placement.position[2]).abs() < 0.1
                && (other.position[1] - placement.position[1] - direction * rules::CELL_SIZE[1])
                    .abs()
                    < 0.1
                && rules::find_piece(&self.data.pieces, &other.tech)
                    .is_some_and(|piece| piece.cell_type == owner.cell_type)
        })
    }
    /// Authored WaterPark ceiling/floor variant for this tank's
    /// stacking/dome state (Base.BuildRoomGeometry and
    /// BuildLargeRoomGeometry).
    fn waterpark_variant_key(&self, parent: &Placement, slot: Option<usize>) -> Option<String> {
        let owner = rules::find_piece(&self.data.pieces, &parent.tech)?;
        let own = self.tank_mask(parent);
        let above_room = self.stacked_room(parent, 1.0);
        let below_room = self.stacked_room(parent, -1.0);
        let above = above_room.map(|room| self.tank_mask(room)).unwrap_or(0);
        let below = below_room.map(|room| self.tank_mask(room)).unwrap_or(0);
        let dome = self.plan.attachments.iter().any(|a| {
            a.parent_id == parent.id
                && rules::find_piece(&self.data.pieces, &a.tech)
                    .is_some_and(|piece| piece.occupancy == "ceiling")
        });
        // This tank's pair bits within the centre-cell mask.
        let pair = |mask: u8| -> u8 {
            let start = slot.unwrap_or(0).min(2);
            (mask >> start) & 3
        };
        let ceiling = if owner.cell_type == "Room" {
            if above != 0 {
                "Middle"
            } else if dome {
                "GlassDome"
            } else if above_room.is_some() {
                "Glass"
            } else {
                "Top"
            }
        } else if pair(above) == 3 {
            "Middle"
        } else if dome {
            "GlassDome"
        } else if above_room.is_some() {
            match pair(above) {
                1 => "MiddleTop",
                2 => "TopMiddle",
                3 => "MiddleMiddle",
                _ => "Glass",
            }
        } else {
            "Top"
        };
        let floor = if owner.cell_type == "Room" {
            if below != 0 { "Middle" } else { "Bottom" }
        } else if pair(below) == 3 {
            "Middle"
        } else {
            match pair(below) {
                1 => "MiddleBottom",
                2 => "BottomMiddle",
                3 => "MiddleMiddle",
                _ => "Bottom",
            }
        };
        let _ = own;
        Some(format!("{}:{ceiling}:{floor}", owner.cell_type))
    }
    /// Use a face model authored for its parent room (underwater hatch by
    /// default), including the short end wall of a moonpool or large room.
    fn attachment_mesh<'a>(
        piece: &'a Piece,
        parent: Option<&Piece>,
        slot: Option<usize>,
    ) -> &'a str {
        let Some(parent) = parent else {
            return &piece.mesh;
        };
        let Some(variants) = piece.extra.get("mesh_variants") else {
            return &piece.mesh;
        };
        let key = rules::attachment_variant_key(parent, slot);
        variants
            .get(&key)
            .or_else(|| variants.get(&parent.cell_type))
            .or_else(|| {
                (parent.cell_type == "LargeRoomRotated")
                    .then(|| variants.get("LargeRoom"))
                    .flatten()
            })
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&piece.mesh)
    }
    fn has_dome(&self, parent_id: u64) -> bool {
        self.plan.attachments.iter().any(|a| {
            a.parent_id == parent_id
                && rules::find_piece(&self.data.pieces, &a.tech)
                    .is_some_and(|piece| piece.occupancy == "ceiling")
        })
    }
    /// Attachment mesh honouring the authored UnderDome variant
    /// (bio/nuclear reactors) when the parent room has a glass dome.
    fn attachment_mesh_in_room(
        &self,
        piece: &Piece,
        parent: &Placement,
        slot: Option<usize>,
    ) -> String {
        if self.has_dome(parent.id)
            && let Some(mesh) = piece
                .extra
                .get("mesh_variants")
                .and_then(|variants| variants.get("UnderDome"))
                .and_then(serde_json::Value::as_str)
                .filter(|mesh| !mesh.is_empty())
        {
            return mesh.to_owned();
        }
        Self::attachment_mesh(
            piece,
            rules::find_piece(&self.data.pieces, &parent.tech),
            slot,
        )
        .to_owned()
    }
    fn partition_mesh(&self, key: &str) -> Option<&str> {
        let piece = rules::find_piece(&self.data.pieces, "BasePartition")?;
        piece
            .extra
            .get("partition_meshes")
            .and_then(|v| v.get(key))
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                (key == "PartitionCentralI" && !piece.mesh.is_empty())
                    .then_some(piece.mesh.as_str())
            })
    }
    fn instances(&self) -> Arc<[Instance]> {
        self.sync_derived();
        // Recolouring is the only per-frame change; cache it keyed by the
        // selection so unchanged frames share one Arc<[Instance]>.
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let mut selected: Vec<u64> = self.selected_ids.iter().copied().collect();
        selected.sort_unstable();
        selected.hash(&mut hasher);
        let selection_key = hasher.finish();
        if let Some((key, instances)) = &self.derived.borrow().instances
            && *key == selection_key
        {
            return instances.clone();
        }
        let mut instances = self.build_instances();
        for instance in &mut instances {
            if self.selected_ids.contains(&instance.id) {
                instance.color = crate::ui_polish::color_tint(crate::ui_polish::ACCENT());
            }
        }
        let instances: Arc<[Instance]> = instances.into();
        self.derived.borrow_mut().instances = Some((selection_key, instances.clone()));
        instances
    }
    fn build_instances(&self) -> Vec<Instance> {
        // Only ladders and containment tanks can open floor/ceiling inserts.
        let openings: Vec<_> = self
            .plan
            .attachments
            .iter()
            .filter(|a| {
                rules::find_piece(&self.data.pieces, &a.tech)
                    .is_some_and(|p| p.occupancy == "ladder" || p.key() == "BaseWaterPark")
            })
            .cloned()
            .collect();
        // Indexes so per-placement work does not rescan every attachment
        // and placement (was O(P*(P+A)) on large bases).
        let mut attachments_by_parent: HashMap<u64, Vec<&Attachment>> = HashMap::new();
        for attachment in &self.plan.attachments {
            attachments_by_parent
                .entry(attachment.parent_id)
                .or_default()
                .push(attachment);
        }
        let foundation_cells: HashSet<[i32; 3]> = self
            .plan
            .placements
            .iter()
            .filter_map(|other| {
                rules::find_piece(&self.data.pieces, &other.tech)
                    .filter(|piece| piece.cell_type == "Foundation")
                    .map(|foundation| rules::occupied_cells(foundation, other))
            })
            .flatten()
            .collect();
        // Same-type rooms by occupied-cell set, for stacked checks.
        let mut rooms_by_cells: HashMap<Vec<[i32; 3]>, Vec<&Placement>> = HashMap::new();
        for other in &self.plan.placements {
            if let Some(other_piece) = rules::find_piece(&self.data.pieces, &other.tech)
                && matches!(
                    other_piece.cell_type.as_str(),
                    "Room" | "LargeRoom" | "LargeRoomRotated"
                )
            {
                let cells: Vec<[i32; 3]> = rules::occupied_cells(other_piece, other)
                    .into_iter()
                    .collect();
                rooms_by_cells.entry(cells).or_default().push(other);
            }
        }
        let mut result = Vec::new();
        for p in &self.plan.placements {
            let Some(piece) = rules::find_piece(&self.data.pieces, &p.tech) else {
                continue;
            };
            let color = [1.; 3];
            let render_yaw =
                rules::placement_render_yaw(&self.data.pieces, &self.plan.placements, p);
            let mut meshes = vec![piece.mesh.as_str()];
            if let Some(body) = piece
                .extra
                .get("body_mesh")
                .and_then(serde_json::Value::as_str)
                .filter(|body| !body.is_empty())
            {
                meshes = vec![body];
                let blocked = rules::blocked_walls(&self.data.pieces, &self.plan.placements, p.id);
                let attachments: Vec<_> = attachments_by_parent
                    .get(&p.id)
                    .map(|rows| rows.to_vec())
                    .unwrap_or_default();
                // Only the same room footprint replaces a stacked roof/floor;
                // an unrelated piece one layer above must not open the room.
                let cells = rules::occupied_cells(piece, p);
                let stacked = |direction: f32| {
                    if !matches!(
                        piece.cell_type.as_str(),
                        "Room" | "LargeRoom" | "LargeRoomRotated"
                    ) {
                        return false;
                    }
                    // Candidate rooms share this footprint shifted one
                    // layer; look them up by their occupied cells.
                    let layer =
                        (direction * rules::CELL_SIZE[1] / rules::CELL_SIZE[1]).round() as i32;
                    let shifted: Vec<[i32; 3]> =
                        cells.iter().map(|c| [c[0], c[1] + layer, c[2]]).collect();
                    rooms_by_cells.get(&shifted).is_some_and(|rows| {
                        rows.iter().any(|other| {
                            other.id != p.id
                                && (other.position[1]
                                    - p.position[1]
                                    - direction * rules::CELL_SIZE[1])
                                    .abs()
                                    < 0.1
                                && rules::find_piece(&self.data.pieces, &other.tech)
                                    .is_some_and(|op| op.cell_type == piece.cell_type)
                        })
                    })
                };
                let above = stacked(1.);
                let below = stacked(-1.);
                let foundation_below = cells
                    .iter()
                    .any(|c| foundation_cells.contains(&[c[0], c[1] - 1, c[2]]));
                let roof = attachments.iter().any(|a| {
                    rules::find_piece(&self.data.pieces, &a.tech)
                        .is_some_and(|p| p.occupancy == "ceiling")
                });
                // Interior ceiling/floor shells swap to the authored
                // hole pieces where a WaterPark crosses the boundary
                // (Base.largeRoomInteriorTopPieces/BottomPieces, Room
                // InteriorTopHole/BottomHole); the plain shells would
                // roof over a stacked aquarium.
                let own_tank = self.tank_mask(p);
                let below_tank = self
                    .stacked_room(p, -1.0)
                    .map(|room| self.tank_mask(room))
                    .unwrap_or(0);
                let aligned =
                    own_tank == 0 || below_tank == 0 || (own_tank == 6) == (below_tank == 6);
                let floor_hole_mask = if piece.cell_type == "Room" {
                    below_tank
                } else if aligned {
                    own_tank | below_tank
                } else {
                    own_tank
                };
                if let Some(parts) = piece
                    .extra
                    .get("mesh_parts")
                    .and_then(serde_json::Value::as_array)
                {
                    for part in parts {
                        let role = part["role"].as_str().unwrap_or("");
                        let slot = part["wall_slot"].as_u64().map(|v| v as usize);
                        let occupied = slot.is_some_and(|slot| {
                            blocked.contains(&slot)
                                || attachments.iter().any(|a| {
                                    a.wall_slot == Some(slot)
                                        && rules::find_piece(&self.data.pieces, &a.tech)
                                            .is_some_and(|p| {
                                                matches!(
                                                    p.occupancy.as_str(),
                                                    "wall" | "bulkhead" | "console"
                                                ) && (p.key() != "BaseFiltrationMachine"
                                                    || piece.cell_type == "Room"
                                                    || Self::attachment_mesh(
                                                        p,
                                                        Some(piece),
                                                        a.wall_slot,
                                                    ) != p.mesh)
                                                    && (p.key() != "BasePlanter"
                                                        || p.extra
                                                            .get("wall_replacement")
                                                            .and_then(|v| v.as_bool())
                                                            == Some(true))
                                            })
                                })
                        });
                        if matches!(role, "floor_cover" | "ceiling_cover")
                            && let Some(cell) = part
                                .get("cell")
                                .and_then(|v| serde_json::from_value::<[i32; 3]>(v.clone()).ok())
                            && rules::cover_is_open(
                                &self.data.pieces,
                                &self.plan.placements,
                                &openings,
                                p.id,
                                cell,
                                role == "ceiling_cover",
                            )
                        {
                            if let Some(opened) = part["opened_mesh"].as_str() {
                                meshes.push(opened);
                                continue;
                            }
                            // Older corridor imports lack the opened
                            // insert; keep the surrounding panel until
                            // reimport rather than leaving a full hole.
                            if piece.cell_type != "Corridor" {
                                continue;
                            }
                        }
                        if occupied
                            && matches!(role, "fixed_wall" | "ceiling_cover" | "floor_cover")
                        {
                            // Authored corridor side/top/bottom panel
                            // replaced by the fitted face piece.
                            continue;
                        }
                        if role == "wall" && occupied {
                            // A connection replaces a closed face with the
                            // game's connector collar, rather than a bare hole.
                            if slot.is_some_and(|slot| blocked.contains(&slot)) {
                                if let Some(mesh) =
                                    part["connection_mesh"].as_str().filter(|s| !s.is_empty())
                                {
                                    meshes.push(mesh);
                                } else if piece.cell_type != "Corridor"
                                    && part["connection_cap"].as_bool() != Some(true)
                                    && let Some(mesh) = part["mesh"].as_str()
                                {
                                    // Keep a room wall if an old export has
                                    // no collar. Corridor wall parts are the
                                    // authored closed caps instead: keeping
                                    // one at a connected face leaves a tube
                                    // protruding into the neighbouring piece.
                                    meshes.push(mesh);
                                }
                            }
                            continue;
                        }
                        // Support legs are intentionally hidden in the planner.
                        if role == "exterior_support" {
                            continue;
                        }
                        if role == "exterior_floor"
                            && foundation_below
                            && !below
                            && let Some(mesh) = part["foundation_mesh"].as_str()
                        {
                            meshes.push(mesh);
                            continue;
                        }
                        // A fitted glass dome swaps the solid interior
                        // ceiling for the authored interior glass shell
                        // (RoomInteriorTopGlass); without it the dome
                        // shows its exterior shell from inside.
                        if role == "interior_roof_glass" && !roof {
                            continue;
                        }
                        if let Some(mask) = role.strip_prefix("interior_roof_hole") {
                            let wanted = if mask.is_empty() {
                                own_tank != 0
                            } else {
                                mask.strip_prefix('_').and_then(|m| m.parse::<u8>().ok())
                                    == Some(own_tank)
                            };
                            if roof || !wanted {
                                continue;
                            }
                        }
                        if let Some(mask) = role.strip_prefix("interior_floor_hole") {
                            let wanted = if mask.is_empty() {
                                floor_hole_mask != 0
                            } else {
                                mask.strip_prefix('_').and_then(|m| m.parse::<u8>().ok())
                                    == Some(floor_hole_mask)
                            };
                            if !wanted {
                                continue;
                            }
                        }
                        if role == "interior_roof"
                            && (roof
                                || own_tank != 0
                                    && (piece.cell_type == "Room"
                                        || matches!(own_tank, 3 | 6 | 12 | 15)))
                        {
                            continue;
                        }
                        if role == "interior_floor"
                            && floor_hole_mask != 0
                            && (piece.cell_type == "Room"
                                || matches!(floor_hole_mask, 3 | 6 | 12 | 15))
                        {
                            continue;
                        }
                        // Floor/ceiling covers are the interior
                        // squares around ladder cells: they render in
                        // stacked rooms too (lower ceiling, upper
                        // floor), with only the fitted ladder/tank
                        // cell opened above. Suppressing them when
                        // stacked removed every ladder square. A
                        // fitted glass dome is different: Base
                        // BuildRoomGeometry/BuildLargeRoomGeometry
                        // skip every Solid Above face when the dome
                        // face is set, so the ceiling squares (and
                        // the exterior roof) go, leaving the
                        // interior glass shell and the dome itself.
                        if roof && matches!(role, "roof" | "ceiling_cover")
                            || role == "roof" && above
                            || matches!(role, "exterior_floor" | "exterior_support") && below
                        {
                            continue;
                        }
                        if let Some(mesh) = part["mesh"].as_str() {
                            meshes.push(mesh);
                        }
                    }
                }
            }
            // A fitted observatory hatch is the face piece itself;
            // adding the cover/connector shell behind it doubles
            // the dome wall seen from inside.
            let observatory_hatch = piece.cell_type == "Observatory"
                && self.plan.attachments.iter().any(|a| {
                    a.parent_id == p.id
                        && rules::find_piece(&self.data.pieces, &a.tech)
                            .is_some_and(|piece| piece.key() == "BaseHatch")
                });
            if piece.cell_type == "Observatory" && !observatory_hatch {
                let connected =
                    !rules::blocked_walls(&self.data.pieces, &self.plan.placements, p.id)
                        .is_empty();
                let key = if connected {
                    "opening_connection_mesh"
                } else {
                    "opening_cover_mesh"
                };
                if let Some(mesh) = piece.extra.get(key).and_then(serde_json::Value::as_str) {
                    meshes.push(mesh);
                }
            }
            for mesh in meshes.into_iter().filter(|m| !m.is_empty()) {
                result.push(Instance {
                    id: p.id,
                    name: piece.display_label(),
                    mesh: mesh.into(),
                    position: p.position,
                    rotation: Instance::yaw_rotation(render_yaw),
                    bounds: piece.bounds,
                    color,
                });
            }
        }
        // Partition halves form one game junction per grid cell. Rendering a
        // complete I-wall for every half duplicates walls and loses T/corners.
        for parent in &self.plan.placements {
            let Some(owner) = rules::find_piece(&self.data.pieces, &parent.tech) else {
                continue;
            };
            for cell_index in 0..owner.grid_cells.len() {
                let Some(visual) = rules::partition_visual(
                    &self.data.pieces,
                    &self.plan.placements,
                    &self.plan.attachments,
                    parent.id,
                    cell_index,
                ) else {
                    continue;
                };
                let members: Vec<_> = self
                    .plan
                    .attachments
                    .iter()
                    .filter(|a| {
                        a.parent_id == parent.id
                            && a.wall_slot.is_some_and(|s| s / 4 == cell_index)
                            && rules::find_piece(&self.data.pieces, &a.tech).is_some_and(|p| {
                                matches!(p.occupancy.as_str(), "partition" | "partition_door")
                            })
                    })
                    .collect();
                let id = members.first().map(|a| a.id).unwrap_or(parent.id);
                if let Some(mesh) = self.partition_mesh(&visual.piece_key) {
                    result.push(Instance {
                        id,
                        name: rules::find_piece(&self.data.pieces, &visual.piece_key)
                            .map(|piece| piece.display_label())
                            .unwrap_or_else(|| visual.piece_key.clone()),
                        mesh: mesh.into(),
                        position: visual.position,
                        rotation: Instance::yaw_rotation(visual.yaw),
                        bounds: [-2.5, -1.75, -2.5, 2.5, 1.75, 2.5],
                        color: [1.; 3],
                    });
                }
                if visual.has_door
                    && let Some(mesh) = self.partition_mesh("PartitionDoor")
                {
                    let id = members
                        .iter()
                        .find(|a| {
                            rules::find_piece(&self.data.pieces, &a.tech)
                                .is_some_and(|p| p.occupancy == "partition_door")
                        })
                        .map(|a| a.id)
                        .unwrap_or(id);
                    result.push(Instance {
                        id,
                        name: rules::find_piece(&self.data.pieces, "BasePartitionDoor")
                            .map(|piece| piece.display_label())
                            .unwrap_or_else(|| "PartitionDoor".into()),
                        mesh: mesh.into(),
                        position: visual.door_position,
                        rotation: Instance::yaw_rotation(visual.door_yaw),
                        bounds: [-2.5, -1.75, -2.5, 2.5, 1.75, 2.5],
                        color: [1.; 3],
                    });
                }
            }
        }
        // Structural wall pieces can be placed from outside.
        for a in &self.plan.attachments {
            let Some(piece) = rules::find_piece(&self.data.pieces, &a.tech) else {
                continue;
            };
            let Some(parent) = self.plan.placements.iter().find(|p| p.id == a.parent_id) else {
                continue;
            };
            if matches!(piece.occupancy.as_str(), "partition" | "partition_door") {
                continue;
            }
            let transform = if piece.occupancy == "ladder" {
                rules::ladder_render_transform(
                    &self.data.pieces,
                    &self.plan.placements,
                    parent,
                    piece,
                    a.wall_slot,
                )
            } else {
                rules::attachment_transform(&self.data.pieces, parent, piece, a.wall_slot)
            };
            if let Some((position, yaw)) = transform {
                result.push(Instance {
                    id: a.id,
                    name: piece.display_label(),
                    mesh: if piece.key() == "BaseWaterPark" {
                        self.waterpark_variant_key(parent, a.wall_slot)
                            .and_then(|key| {
                                piece
                                    .extra
                                    .get("mesh_variants")
                                    .and_then(|variants| variants.get(&key))
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::to_owned)
                            })
                            .unwrap_or_else(|| {
                                Self::attachment_mesh(
                                    piece,
                                    rules::find_piece(&self.data.pieces, &parent.tech),
                                    a.wall_slot,
                                )
                                .to_owned()
                            })
                    } else {
                        self.attachment_mesh_in_room(piece, parent, a.wall_slot)
                    },
                    position,
                    rotation: Instance::yaw_rotation(yaw),
                    bounds: piece.bounds,
                    color: [1.; 3],
                });
            }
        }

        for item in &self.plan.free_placements {
            let Some(piece) = rules::find_piece(&self.data.pieces, &item.tech) else {
                continue;
            };
            if piece.mesh.is_empty() {
                continue;
            }
            result.push(Instance {
                id: item.id,
                name: piece.display_label(),
                mesh: piece.mesh.clone(),
                position: item.position,
                rotation: item.rotation,
                bounds: piece.bounds,
                color: [1.; 3],
            });
        }

        result
    }
    /// Planner shortcuts remain active after catalog/control clicks. Text
    /// fields keep their editing keys; Escape always cancels the current tool.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        // Escape minimises an expanded floor plan first, before
        // cancelling the current tool.
        if self.floorplan_state.expanded
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.floorplan_state.toggle_expanded();
            self.dirty = true;
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.selected_piece = None;
            self.selected = None;
            self.selected_ids.clear();
            self.inspect = false;
            self.message.clear();
            self.dirty = true;
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        let editing = ctx
            .memory(|m| m.focused())
            .and_then(|id| egui::TextEdit::load_state(ctx, id))
            .is_some();
        if !editing {
            self.clipboard_shortcuts(ctx);
            let delete = ctx.input_mut(|i| {
                [egui::Modifiers::NONE, egui::Modifiers::SHIFT]
                    .into_iter()
                    .any(|m| {
                        i.consume_key(m, egui::Key::Delete)
                            || i.consume_key(m, egui::Key::Backspace)
                    })
            });
            if delete && !self.selected_ids.is_empty() {
                self.remove_selected();
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                self.level = (self.level + 1).min(100);
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                self.level = (self.level - 1).max(-100);
            }
            // Left/right have no planner action and must not adjust a focused
            // control or transfer focus to another GUI element.
            ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft);
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight);
            });
        }
    }
    fn catalog_piece_visible(_piece: &Piece) -> bool {
        true
    }
    fn left(&mut self, ui: &mut egui::Ui) -> bool {
        let mut import = false;
        // Same resizable/auto-fit section as Catalogue and the right
        // panel: drag the divider to set a persisted height,
        // double-click to return to auto-fit.
        crate::ui_polish::resizable_section(
            ui,
            "base-options-section",
            "Options",
            crate::ui_polish::SECTION_HEIGHT_LG,
            crate::ui_polish::SECTION_MIN_HEIGHT,
            |ui| {
                crate::ui_polish::button_group(ui, |ui| {
                    ui.selectable_value(&mut self.inspect, false, "Place");
                    ui.selectable_value(&mut self.inspect, true, "Inspect");
                });
                if let Some(piece) = self
                    .selected_piece
                    .as_deref()
                    .and_then(|key| rules::find_piece(&self.data.pieces, key))
                {
                    // Same Base Planning name exception: cut off
                    // with an ellipsis at the panel width instead of
                    // widening the panel back when it is dragged
                    // narrow. Full text stays on hover.
                    let badge_text = format!(
                        "{}: {}",
                        if self.inspect {
                            "Inspecting"
                        } else {
                            "Placing"
                        },
                        piece.display_label()
                    );
                    crate::ui_polish::value_box(
                        ui,
                        &badge_text,
                        crate::ui_polish::ACCENT(),
                        &badge_text,
                        ui.available_width(),
                    );
                } else if !self.selected_ids.is_empty() {
                    crate::ui_polish::badge(
                        ui,
                        &format!("{} selected", self.selected_ids.len()),
                        crate::ui_polish::ACCENT(),
                    );
                }
                ui.checkbox(&mut self.show_ghost, "Placement Preview");
                ui.checkbox(&mut self.show_icons, "Show Icons");
                if ui
                    .checkbox(&mut self.show_floor_plan, "Show Floor Plan")
                    .changed()
                {
                    self.save_view_options();
                }
                ui.checkbox(&mut self.view.textures, "Base Textures");
                ui.checkbox(&mut self.view.transparency, "Transparency");
                if ui
                    .checkbox(&mut self.ordered_removal, "Ordered Removal")
                    .changed()
                {
                    self.save_view_options();
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label("Layer");
                    ui.add(egui::DragValue::new(&mut self.level).range(-100..=100));
                    ui.weak(format!("{:.1} m", self.level as f32 * rules::CELL_SIZE[1]));
                });
                ui.horizontal_wrapped(|ui| {
                    // Rotation value outside the button: Rotate 90°
                    if ui.button("Rotate").clicked() {
                        self.rotate_selection();
                    }
                    ui.label(format!("{}°", self.yaw as u16 * 90));
                });
                let remove_selected = ui.add_enabled(
                    !self.selected_ids.is_empty(),
                    crate::ui_polish::danger_button("Remove Selected"),
                );
                if self.selected_ids.is_empty() {
                    remove_selected
                        .disabled_hover_text_once("Select pieces in the plan or list first.");
                } else if remove_selected.clicked() {
                    self.remove_selected();
                }
                let selected_free: Vec<_> = self
                    .plan
                    .free_placements
                    .iter()
                    .filter(|item| self.selected_ids.contains(&item.id))
                    .cloned()
                    .collect();
                if let Some(first) = selected_free.first() {
                    ui.separator();
                    let name = if selected_free.len() == 1 {
                        rules::find_piece(&self.data.pieces, &first.tech)
                            .map(|piece| piece.display_label())
                            .unwrap_or_else(|| {
                                crate::identifiers::tech_label(&first.tech, &first.tech)
                            })
                    } else {
                        format!("{} selected", selected_free.len())
                    };
                    ui.strong(name);
                    for (axis, label) in [(0, "X"), (1, "Y"), (2, "Z")] {
                        let mut value = first.position[axis];
                        let changed = ui
                            .horizontal_wrapped(|ui| {
                                ui.label(label);
                                ui.add(
                                    egui::DragValue::new(&mut value)
                                        .range(-100_000.0..=100_000.0)
                                        .speed(0.1)
                                        .suffix(" m"),
                                )
                                .changed()
                            })
                            .inner;
                        if changed {
                            let delta = value - first.position[axis];
                            for item in &mut self.plan.free_placements {
                                if self.selected_ids.contains(&item.id) {
                                    item.position[axis] += delta;
                                }
                            }
                            self.dirty = true;
                        }
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Rotation");
                        ui.add(
                            egui::DragValue::new(&mut self.free_rotation_step)
                                .range(1.0..=90.0)
                                .speed(1.0)
                                .suffix("°"),
                        );
                    });
                    crate::ui_polish::button_group(ui, |ui| {
                        if ui.button("Yaw").clicked() {
                            self.rotate_free_selection([0.0, 1.0, 0.0], self.free_rotation_step);
                        }
                        if ui.button("Pitch").clicked() {
                            self.rotate_free_selection([1.0, 0.0, 0.0], self.free_rotation_step);
                        }
                        if ui.button("Roll").clicked() {
                            self.rotate_free_selection([0.0, 0.0, 1.0], self.free_rotation_step);
                        }
                    });
                }
                import = ui.button("Manage Data").clicked();
            },
        );
        self.saved_plans_panel(ui);
        crate::ui_polish::resizable_section(
            ui,
            "base-catalog-section",
            "Catalogue",
            crate::ui_polish::SECTION_HEIGHT_LG,
            crate::ui_polish::SECTION_MIN_HEIGHT,
            |ui| {
                crate::ui_polish::search_field(ui, &mut self.search, "Search base pieces…");
                let query = crate::ui_polish::normalised_query(&self.search);
                let mut tree = Branch::default();
                for (i, piece) in self.data.pieces.iter().enumerate() {
                    if Self::catalog_piece_visible(piece)
                        && (query.is_empty()
                            || format!(
                                "{} {} {} {}",
                                piece.name,
                                piece.tech,
                                piece.id,
                                crate::identifiers::tech_id(piece.key())
                                    .map(|id| format!("[{id}] {id}"))
                                    .unwrap_or_default()
                            )
                            .to_lowercase()
                            .contains(&query))
                    {
                        tree.insert(&piece.category, i);
                    }
                }
                fn count(branch: &Branch) -> usize {
                    branch.pieces.len()
                        + branch
                            .children
                            .iter()
                            .map(|(_, child)| count(child))
                            .sum::<usize>()
                }
                ui.weak(format!("{} matching pieces", count(&tree)));
                let mut expand_all = None;
                crate::ui_polish::expand_collapse_all_enabled(
                    ui,
                    &mut expand_all,
                    query.is_empty(),
                );
                if let Some(open) = expand_all {
                    fn paths(branch: &Branch, path: &str, out: &mut Vec<String>) {
                        for (name, child) in &branch.children {
                            out.push(format!("base/{path}/{name}/false"));
                            paths(child, &format!("{path}/{name}"), out);
                        }
                    }
                    let mut all = Vec::new();
                    paths(&tree, "catalog", &mut all);
                    if open {
                        self.catalog_open.extend(all);
                    } else {
                        for key in all {
                            self.catalog_open.remove(&key);
                        }
                    }
                }
                self.categories(ui, &tree, "catalog", false);
            },
        );
        import
    }
    fn sidebars(&mut self, ctx: &egui::Context) -> bool {
        let mut import = false;
        let window = crate::ui_polish::window_width(ctx);
        let mut left_panel = self.left_panel;
        left_panel
            .adopt_default_width(crate::ui_polish::LIST_SIDEBAR.responsive_default(window, 0.42));
        crate::ui_polish::hideable_side_panel(
            ctx,
            egui::Id::new("base-options"),
            crate::ui_polish::PanelSide::Left,
            &mut left_panel,
            crate::ui_polish::LIST_SIDEBAR.responsive_range(window, 0.42),
            "Show Options Panel",
            |ui| {
                import = crate::ui_polish::sidebar_scroll_pill(ui, "base-left", false, |ui| {
                    self.left(ui)
                });
            },
        );
        self.left_panel = left_panel;
        let mut right_panel = self.right_panel;
        right_panel.adopt_default_width(
            crate::ui_polish::INSPECTOR_SIDEBAR.responsive_default(window, 0.42),
        );
        if window < 980. {
            // Narrow window: the requirements inspector collapses
            // to a bottom strip so the canvas keeps usable width
            // instead of two sidebars squeezing it to nothing. A
            // panel hidden in the wide layout stays hidden here,
            // reopening from the same edge arrow tab.
            if crate::ui_polish::hideable_panel_edge_tab(
                ctx,
                egui::Id::new("base-requirements"),
                crate::ui_polish::PanelSide::Right,
                &mut right_panel,
                crate::ui_polish::INSPECTOR_SIDEBAR.responsive_range(window, 0.42),
                "Show Requirements Panel",
            ) {
                self.right_panel = right_panel;
                return import;
            }
            egui::TopBottomPanel::bottom("base-requirements-bottom")
                .default_height(220.)
                .height_range(120.0..=420.0)
                .resizable(true)
                .show(ctx, |ui| {
                    crate::ui_polish::central_scroll(ui, "base-right-bottom", |ui| self.right(ui));
                });
        } else {
            crate::ui_polish::hideable_side_panel(
                ctx,
                egui::Id::new("base-requirements"),
                crate::ui_polish::PanelSide::Right,
                &mut right_panel,
                crate::ui_polish::INSPECTOR_SIDEBAR.responsive_range(window, 0.42),
                "Show Requirements Panel",
                |ui| {
                    crate::ui_polish::sidebar_scroll(ui, "base-right", |ui| self.right(ui));
                },
            );
        }
        self.right_panel = right_panel;
        import
    }
    /// Frozen snapshot of the whole current plan for the 2D
    /// Map, or `None` when the plan has no pieces. The copy is
    /// deep: later planner edits never update it. Disabled
    /// partitions fold into the attachments so partition pieces
    /// do not vanish, and the plan depth (positive metres below
    /// the surface) becomes the signed world Y the Map stores.
    fn map_snapshot(&self) -> Option<crate::map_screen::planner::MapPlanSnapshot> {
        if self.plan.placements.is_empty() && self.plan.free_placements.is_empty() {
            return None;
        }
        let name = match self.plan.base_names.values().collect::<Vec<_>>().as_slice() {
            [only] if !only.trim().is_empty() => (*only).clone(),
            _ => "Base Plan".to_owned(),
        };
        let mut attachments = (*self.plan.attachments).clone();
        attachments.extend(self.plan.disabled_partitions.iter().cloned());
        Some(crate::map_screen::planner::MapPlanSnapshot {
            name,
            depth: if self.plan.depth == 0. {
                0.
            } else {
                -self.plan.depth
            },
            placements: (*self.plan.placements).clone(),
            attachments,
            free_placements: (*self.plan.free_placements).clone(),
        })
    }
    /// Queue the current plan for the Map; false when empty.
    fn queue_map_snapshot(&mut self) -> bool {
        match self.map_snapshot() {
            Some(snapshot) => {
                self.pending_map_snapshots.push_back(snapshot);
                true
            }
            None => false,
        }
    }
    pub(crate) fn has_pending_map_snapshots(&self) -> bool {
        !self.pending_map_snapshots.is_empty()
    }
    pub(crate) fn take_pending_map_snapshots(
        &mut self,
    ) -> VecDeque<crate::map_screen::planner::MapPlanSnapshot> {
        std::mem::take(&mut self.pending_map_snapshots)
    }
    pub fn ui(&mut self, ctx: &egui::Context, frame: &eframe::Frame) -> bool {
        self.poll_model_export(ctx);
        self.ensure_loaded();
        // Undo runs before taking the frame snapshot, so it never records itself.
        self.history_shortcuts(ctx);
        let before = self.plan.clone();
        let view_options_before = self.view_options_value();
        // Consume planner keys before sliders/buttons can handle them.
        self.shortcuts(ctx);
        if self.invalidated {
            self.view.invalidate(frame.gl().map(|g| g.as_ref()));
            self.invalidated = false;
        }
        if self.error.is_some() {
            let mut import = false;
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::ui_polish::page_header(ui, "Base Planning");
                ui.label("Base Planning data not imported.");
                import = ui.button("Import Base Data").clicked();
                if self.root.join("builder-catalogue.json").exists() {
                    ui.weak(self.error.as_deref().unwrap_or_default());
                }
            });
            return import;
        }
        let import = self.sidebars(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            self.view.controls(ui);
            let instances = self.instances();
            let mut ghost_instances: Vec<Instance> = Vec::new();
            if !self.show_floor_plan {
                self.floorplan_state.expanded = false;
            }
            let floorplan_rect = (self.show_floor_plan
                && (!self.plan.placements.is_empty() || !self.plan.free_placements.is_empty()))
            .then(|| {
                let available = ui.available_rect_before_wrap();
                if self.floorplan_state.expanded {
                    // Fill the planner viewport; pan/zoom and the
                    // Level/Show Interior controls stay inside.
                    available
                } else {
                    let width = 300.0_f32.min((available.width() - 24.0).max(120.0));
                    let height = 272.0_f32.min((available.height() - 24.0).max(120.0));
                    egui::Rect::from_min_size(
                        egui::pos2(available.right() - width - 12.0, available.top() + 12.0),
                        egui::vec2(width, height),
                    )
                }
            });
            // Add to Map lives in the floor plan preview's
            // controls row (see below), not floating over the
            // planner viewport.
            let excluded: Vec<egui::Rect> = floorplan_rect.into_iter().collect();
            let input = self.view.interact_excluding(
                ui,
                &instances,
                self.level as f32 * rules::CELL_SIZE[1],
                &excluded,
            );
            if input.rotate {
                self.rotate_selection();
            }
            let hit_parent = input.hit.and_then(|id| {
                self.plan
                    .placements
                    .iter()
                    .find(|p| p.id == id)
                    .map(|p| p.id)
                    .or_else(|| {
                        self.plan
                            .attachments
                            .iter()
                            .find(|a| a.id == id)
                            .map(|a| a.parent_id)
                    })
                    .or_else(|| {
                        self.plan
                            .free_placements
                            .iter()
                            .find(|item| item.id == id)
                            .map(|item| item.id)
                    })
            });
            if input.inspect || (self.inspect || self.selected_piece.is_none()) && input.place {
                if let Some(id) = input.hit {
                    self.select_components(
                        self.descendants(id),
                        ctx.input(|i| i.modifiers.shift),
                        hit_parent,
                    );
                } else if !ctx.input(|i| i.modifiers.shift) {
                    self.selected_ids.clear();
                    self.selected = None;
                    self.dirty = true;
                }
            }
            if input.remove
                && let Some(id) = input.hit
            {
                let inside_room = self
                    .plan
                    .placements
                    .iter()
                    .find(|p| p.id == id)
                    .and_then(|p| {
                        rules::find_piece(&self.data.pieces, &p.tech).map(|piece| (p, piece))
                    })
                    .is_some_and(|(p, piece)| {
                        piece.is_cell()
                            && piece.cell_type != "Foundation"
                            && input.ray.is_some_and(|(origin, _)| {
                                let local = rules::rotate(
                                    std::array::from_fn(|i| origin[i] - p.position[i]),
                                    (4 - p.yaw % 4) % 4,
                                );
                                (0..3).all(|i| {
                                    local[i] >= piece.bounds[i] && local[i] <= piece.bounds[i + 3]
                                })
                            })
                    });
                if inside_room {
                    // Interior miss-clicks select the room, never erase it and
                    // every installed component. The explicit remove button
                    // remains available when the whole room is intended.
                    self.selected = Some(id);
                } else {
                    self.remove(id);
                }
            }
            if !self.inspect
                && !input.inspect
                && let Some(piece) = self
                    .selected_piece
                    .as_ref()
                    .and_then(|s| rules::find_piece(&self.data.pieces, s))
                    .cloned()
            {
                if piece.is_interior() {
                    if let Some(parent) = hit_parent
                        .and_then(|id| self.plan.placements.iter().find(|p| p.id == id))
                        .cloned()
                        && let Some(owner) =
                            rules::find_piece(&self.data.pieces, &parent.tech).cloned()
                    {
                        let point = input.surface.or(input.cursor).unwrap_or(parent.position);
                        let floor_point = input
                            .ray
                            .and_then(|(origin, direction)| {
                                if direction[1].abs() < 1e-6 {
                                    return None;
                                }
                                let floor_height = parent.position[1] - rules::CELL_SIZE[1] * 0.5;
                                let distance = (floor_height - origin[1]) / direction[1];
                                (distance >= 0.).then(|| {
                                    std::array::from_fn(|i| origin[i] + direction[i] * distance)
                                })
                            })
                            .unwrap_or(point);
                        let count = rules::slot_count(&owner, &piece);
                        let slot = if !self.auto_slot {
                            self.component_slot(&piece, Some(parent.id))
                        } else if matches!(piece.occupancy.as_str(), "partition" | "partition_door")
                        {
                            // Pick a room cell under the cursor; R chooses the
                            // face direction. Manual cell/face selection remains
                            // available in the Interior placement menu.
                            (0..count)
                                .step_by(4)
                                .min_by(|a, b| {
                                    let distance = |slot| {
                                        rules::attachment_transform(
                                            &self.data.pieces,
                                            &parent,
                                            &piece,
                                            Some(slot),
                                        )
                                        .map(|(p, _)| {
                                            (p[0] - floor_point[0]).powi(2)
                                                + (p[2] - floor_point[2]).powi(2)
                                        })
                                        .unwrap_or(f32::INFINITY)
                                    };
                                    distance(*a).total_cmp(&distance(*b))
                                })
                                .map(|slot| slot + [0, 2, 1, 3][self.yaw as usize % 4])
                        } else if matches!(
                            piece.occupancy.as_str(),
                            "wall" | "bulkhead" | "console" | "center" | "ladder"
                        ) {
                            let target = if matches!(piece.occupancy.as_str(), "center" | "ladder")
                            {
                                floor_point
                            } else {
                                point
                            };
                            // Nearest pointed face wins, using each
                            // slot's face-centre anchor (corridor face
                            // pieces all render from the cell centre, so
                            // transform distance ties every side).
                            // Valid slots beat nearer invalid ones so an
                            // occupied/wrong-type face never traps the
                            // preview on one side.
                            (0..count).min_by(|a, b| {
                                let score = |slot| {
                                    let invalid = rules::interior_allowed(
                                        &self.data.pieces,
                                        &self.plan.placements,
                                        &self.plan.attachments,
                                        parent.id,
                                        &piece,
                                        Some(slot),
                                    )
                                    .is_err();
                                    let distance = rules::slot_anchor(
                                        &self.data.pieces,
                                        &parent,
                                        &piece,
                                        slot,
                                    )
                                    .map(|p| {
                                        (0..3).map(|k| (p[k] - target[k]).powi(2)).sum::<f32>()
                                    })
                                    .unwrap_or(f32::INFINITY);
                                    (invalid, distance)
                                };
                                let (invalid_a, distance_a) = score(*a);
                                let (invalid_b, distance_b) = score(*b);
                                invalid_a
                                    .cmp(&invalid_b)
                                    .then_with(|| distance_a.total_cmp(&distance_b))
                            })
                        } else {
                            self.component_slot(&piece, Some(parent.id))
                        };
                        let valid = rules::interior_allowed(
                            &self.data.pieces,
                            &self.plan.placements,
                            &self.plan.attachments,
                            parent.id,
                            &piece,
                            slot,
                        );
                        if self.show_ghost {
                            let (position, yaw) = if piece.occupancy == "ladder" {
                                rules::ladder_render_transform(
                                    &self.data.pieces,
                                    &self.plan.placements,
                                    &parent,
                                    &piece,
                                    slot,
                                )
                            } else {
                                rules::attachment_transform(
                                    &self.data.pieces,
                                    &parent,
                                    &piece,
                                    slot,
                                )
                            }
                            .unwrap_or((parent.position, parent.yaw as f32 * 90.));
                            let mut ghost_mesh =
                                self.attachment_mesh_in_room(&piece, &parent, slot);
                            let (mut position, mut yaw) = (position, yaw);
                            if matches!(piece.occupancy.as_str(), "partition" | "partition_door")
                                && let Some(slot) = slot
                            {
                                let mut attachments = self.plan.attachments.clone();
                                attachments.push(Attachment {
                                    id: 0,
                                    parent_id: parent.id,
                                    tech: piece.key().into(),
                                    wall_slot: Some(slot),
                                    ..Default::default()
                                });
                                if let Some(visual) = rules::partition_visual(
                                    &self.data.pieces,
                                    &self.plan.placements,
                                    &attachments,
                                    parent.id,
                                    slot / 4,
                                ) {
                                    let key = if piece.occupancy == "partition_door" {
                                        "PartitionDoor"
                                    } else {
                                        &visual.piece_key
                                    };
                                    if let Some(mesh) = self.partition_mesh(key) {
                                        ghost_mesh = mesh.into();
                                    }
                                    if piece.occupancy == "partition_door" {
                                        (position, yaw) = (visual.door_position, visual.door_yaw);
                                    } else {
                                        (position, yaw) = (visual.position, visual.yaw);
                                    }
                                }
                            }
                            ghost_instances.push(Instance {
                                id: 0,
                                name: piece.display_label(),
                                mesh: ghost_mesh,
                                position,
                                rotation: Instance::yaw_rotation(yaw),
                                bounds: piece.bounds,
                                color: if valid.is_ok() {
                                    crate::ui_polish::color_tint(crate::ui_polish::GREEN())
                                } else {
                                    crate::ui_polish::color_tint(crate::ui_polish::RED())
                                },
                            });
                        }
                        if input.place {
                            if valid.is_ok() {
                                self.add_attachment(parent.id, &piece, slot);
                            } else {
                                self.message.set_option(valid.err());
                            }
                        }
                    }
                } else if let Some(mut cursor) = input.cursor {
                    // Use a hit ceiling/floor as the adjacent layer's anchor;
                    // intersecting the active plane alone aims inside the room.
                    if piece.is_cell()
                        && let Some((origin, direction)) = input.ray
                        && let Some(hit) = crate::base_planner_collision::raycast(
                            &self.data.pieces,
                            &self.plan.placements,
                            origin,
                            direction,
                        )
                        && hit.normal[1].abs() > 0.5
                        && let Some(parent) = self
                            .plan
                            .placements
                            .iter()
                            .find(|p| p.id == hit.placement_id)
                        && let Some(owner) = rules::find_piece(&self.data.pieces, &parent.tech)
                        && owner.is_cell()
                        && (cursor[1] - parent.position[1]).abs() <= rules::CELL_SIZE[1] + 0.1
                    {
                        let side = hit.normal[1].signum();
                        cursor = [
                            hit.position[0],
                            parent.position[1] + side * rules::CELL_SIZE[1],
                            hit.position[2],
                        ];
                        if matches!(piece.cell_type.as_str(), "Room" | "LargeRoom")
                            && piece.cell_type == owner.cell_type
                        {
                            cursor[0] = parent.position[0];
                            cursor[2] = parent.position[2];
                        }
                        if piece.cell_type == "Connector" || owner.cell_type == "Connector" {
                            cursor[0] = parent.position[0];
                            cursor[2] = parent.position[2];
                        }
                    }
                    let mut candidate = rules::snap(
                        &piece,
                        &self.data.pieces,
                        &self.plan.placements,
                        cursor,
                        self.yaw,
                    );
                    // Use the imported physical mounting surface, rather than
                    // treating a room's visible bounding box as a solid object.
                    let mut surface_error = None;
                    if !piece.is_cell()
                        && let Some((origin, direction)) = input.ray
                        && let Some(hit) = crate::base_planner_collision::raycast(
                            &self.data.pieces,
                            &self.plan.placements,
                            origin,
                            direction,
                        )
                    {
                        let construction = piece.extra.get("constructable");
                        let field = if hit.normal[1] < -0.33 {
                            "allowedOnCeiling"
                        } else if hit.normal[1] < 0.33 {
                            "allowedOnWall"
                        } else {
                            "allowedOnGround"
                        };
                        if construction
                            .and_then(|c| c.get(field))
                            .and_then(serde_json::Value::as_bool)
                            == Some(false)
                        {
                            surface_error =
                                Some("This piece cannot mount on that surface".to_owned());
                        }
                        if hit.constructable == Some(true)
                            && construction
                                .and_then(|c| c.get("allowedOnConstructables"))
                                .and_then(serde_json::Value::as_bool)
                                == Some(false)
                        {
                            surface_error =
                                Some("This piece cannot mount on another constructable".to_owned());
                        }
                        candidate.position = hit.position;
                        candidate.surface_normal = Some(hit.normal);
                        candidate.allowed_surface = Some((hit.placement_id, hit.collider_id));
                    }
                    let valid = surface_error.map_or_else(
                        || {
                            rules::validate_with_attachments(
                                &piece,
                                &self.data.pieces,
                                &self.plan.placements,
                                &self.plan.attachments,
                                &candidate,
                            )
                        },
                        Err,
                    );
                    if self.show_ghost {
                        let body = piece
                            .extra
                            .get("body_mesh")
                            .and_then(|v| v.as_str())
                            .filter(|v| !v.is_empty());
                        let mut preview_meshes = vec![body.unwrap_or(&piece.mesh)];
                        if body.is_some()
                            && let Some(parts) =
                                piece.extra.get("mesh_parts").and_then(|v| v.as_array())
                        {
                            preview_meshes.extend(
                                parts
                                    .iter()
                                    .filter(|p| p["role"].as_str() != Some("exterior_support"))
                                    .filter_map(|p| p["mesh"].as_str()),
                            );
                        }
                        for mesh in preview_meshes {
                            ghost_instances.push(Instance {
                                id: 0,
                                name: piece.display_label(),
                                mesh: mesh.to_owned(),
                                position: candidate.position,
                                rotation: Instance::yaw_rotation(candidate.yaw as f32 * 90.),
                                bounds: piece.bounds,
                                color: if valid.is_ok() {
                                    crate::ui_polish::color_tint(crate::ui_polish::GREEN())
                                } else {
                                    crate::ui_polish::color_tint(crate::ui_polish::RED())
                                },
                            });
                        }
                    }
                    if input.place {
                        if valid.is_ok() && self.plan.placements.len() < 5000 {
                            let id = self.id();
                            self.plan.placements.push(Placement {
                                id,
                                base_id: candidate.base_id.unwrap_or(id),
                                tech: piece.key().into(),
                                position: candidate.position,
                                yaw: candidate.yaw,
                                temperature: 25.,
                                charging: crate::base_planner_energy::is_charger(piece.key()),
                                ..Default::default()
                            });
                            if piece.is_cell() {
                                self.level =
                                    (candidate.position[1] / rules::CELL_SIZE[1]).round() as i32;
                            }
                            self.select_components(self.descendants(id), false, Some(id));
                            self.dirty = true;
                            self.message.clear();
                        } else {
                            self.message.set_option(valid.err());
                        }
                    }
                }
            }
            self.view
                .paint(ui, frame.gl(), &input, instances, ghost_instances);
            if let Some(rect) = floorplan_rect {
                ui.painter().rect_filled(
                    rect,
                    crate::ui_polish::CARD_RADIUS,
                    crate::ui_polish::CARD_FILL(),
                );
                ui.painter().rect_stroke(
                    rect,
                    crate::ui_polish::CARD_RADIUS,
                    egui::Stroke::new(1.0_f32, crate::ui_polish::CARD_STROKE()),
                    egui::StrokeKind::Inside,
                );
                let inner = rect.shrink(8.0);
                let mut add_to_map_clicked = false;
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    ui.set_clip_rect(inner);
                    add_to_map_clicked = crate::base_floorplan::show_expandable(
                        ui,
                        &self.data.pieces,
                        &self.plan.placements,
                        &self.plan.attachments,
                        &self.plan.free_placements,
                        &mut self.floorplan_state,
                        inner.height(),
                        self.data.floorplan_version,
                        self.plan.disabled_partitions.len(),
                        self.floorplan_debug_toggles,
                        // Current planner plan only, and only while
                        // it has pieces to place; Saved Bases never
                        // show the button.
                        !self.plan.placements.is_empty() || !self.plan.free_placements.is_empty(),
                    );
                });
                if add_to_map_clicked {
                    self.queue_map_snapshot();
                }
            }
            if let Some(message) = self.message.visible(ui.ctx()) {
                crate::ui_polish::painted_label(
                    ui.painter(),
                    input.rect.left_bottom() + egui::vec2(12., -32.),
                    egui::Align2::LEFT_BOTTOM,
                    &message,
                    crate::ui_polish::diagram_font(ui, 0.89),
                    crate::ui_polish::RED(),
                    (input.rect.width() - 24.).max(1.),
                );
            }
        });
        if self.dirty {
            ctx.request_repaint();
        }
        self.rename_window(ctx);
        self.saved_plan_windows(ctx);
        self.record_edit(before);
        // Persist any toggle/level/layer change made this frame,
        // wherever its control lives.
        if self.view_options_value() != view_options_before {
            self.save_view_options();
        }
        self.flush_workspace_if_due();
        if self.workspace_pending {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        self.dirty = false;
        import
    }
}

/// Private rendering fixture entry point; never compiled into the distributed
/// application and never changes the user plan or imported data.
#[cfg(test)]
#[allow(dead_code)] // private rendering fixture entry point, invoked manually
pub(crate) fn preview_scene(root: PathBuf, state: PathBuf) -> Arc<[Instance]> {
    let mut planner = Planner::new(root, state.clone());
    planner.plan =
        serde_json::from_slice(&std::fs::read(state.join("base-plan.json")).unwrap()).unwrap();
    assert!(planner.error.is_none(), "{:?}", planner.error);
    planner.instances()
}

/// Reproducible CPU benchmark using a private plan; no user workspace is changed.
pub(crate) fn benchmark_cpu(args: Vec<PathBuf>) -> Result<(), String> {
    if args.len() != 3 {
        return Err("Expected DATA PLAN OUTPUT paths".into());
    }
    let mut app = Planner::new(
        args[0].clone(),
        args[2]
            .parent()
            .unwrap_or(Path::new("."))
            .join("benchmark-state"),
    );
    if let Some(error) = &app.error {
        return Err(error.clone());
    }
    let full: Plan = serde_json::from_slice(&std::fs::read(&args[1]).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    // Benchmark warmed UI work rather than the newly asynchronous reference load.
    let warm_context = egui::Context::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let state = crate::planning::load_state(&args[0], &warm_context);
        if state.ready && !state.loading {
            if let Some(error) = state.error {
                return Err(error);
            }
            break;
        }
        if std::time::Instant::now() > deadline {
            return Err("Planning reference warmup timed out".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let mut cases = Vec::new();
    for limit in [
        100usize,
        400,
        full.placements.len() + full.attachments.len() + full.free_placements.len(),
    ] {
        app.plan = full.clone();
        if limit < full.placements.len() + full.attachments.len() + full.free_placements.len() {
            let room_count = (limit / 8).max(1);
            let members: Vec<_> = full
                .placements
                .iter()
                .take(room_count)
                .map(|p| p.id)
                .collect();
            app.plan = app.snapshot(Some(&members));
        }
        let context = egui::Context::default();
        let mut scenes = Vec::new();
        let mut panels = Vec::new();
        let mut snapshots = Vec::new();
        for frame in 0..8 {
            let snapshot_start = std::time::Instant::now();
            let before = std::hint::black_box(app.plan.clone());
            let snapshot_ms = snapshot_start.elapsed().as_secs_f64() * 1000.;
            let start = std::time::Instant::now();
            let count = std::hint::black_box(app.instances()).len();
            let scene_ms = start.elapsed().as_secs_f64() * 1000.;
            let start = std::time::Instant::now();
            let output = context.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1450., 930.),
                    )),
                    time: Some(frame as f64 / 60.),
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("bench-left")
                        .exact_width(320.)
                        .show(ctx, |ui| {
                            app.left(ui);
                        });
                    egui::SidePanel::right("bench-right")
                        .exact_width(360.)
                        .show(ctx, |ui| {
                            egui::ScrollArea::vertical().show(ui, |ui| app.right(ui));
                        });
                },
            );
            std::hint::black_box(output);
            if frame > 0 {
                scenes.push(scene_ms);
                panels.push(start.elapsed().as_secs_f64() * 1000.);
                snapshots.push(snapshot_ms);
            }
            app.record_edit(before);
            if frame == 7 {
                cases.push(serde_json::json!({"components":app.plan.placements.len()+app.plan.attachments.len()+app.plan.free_placements.len(),"instances":count,"scene_ms":scenes,"panels_ms":panels,"snapshot_ms":snapshots}));
            }
        }
    }
    std::fs::write(&args[2],serde_json::to_vec_pretty(&serde_json::json!({"scope":"Native release CPU scene preparation and egui side panels; excludes GPU draw and disk model loading", "cases":cases})).unwrap()).map_err(|e|e.to_string())?;
    println!("Wrote {}", args[2].display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_plan_without_daylight_defaults_to_full_daylight() {
        let legacy: Plan = serde_json::from_value(serde_json::json!({
            "placements": [], "attachments": [], "depth": 20
        }))
        .unwrap();
        assert_eq!(legacy.daylight, 1.0);
        let explicit_zero: Plan =
            serde_json::from_value(serde_json::json!({"daylight": 0})).unwrap();
        assert_eq!(explicit_zero.daylight, 0.0);
        assert_eq!(Plan::default().daylight, 1.0);
    }

    #[test]
    fn material_counts_report_unknown_recipes_and_build_time() {
        let item = |id: &str, ingredients: Vec<(&str, u64)>| crate::crafting_model::Item {
            id: id.into(),
            name: id.into(),
            tech_type: String::new(),
            category: "Base".into(),
            menu_paths: Vec::new(),
            icon: None,
            output: 1,
            ingredients: ingredients
                .into_iter()
                .map(|(item, quantity)| crate::crafting_model::Ingredient {
                    item: item.into(),
                    quantity,
                })
                .collect(),
            linked_items: Vec::new(),
            linked_item_ids: Vec::new(),
            legacy: false,
            ..Default::default()
        };
        let catalog = Catalog {
            items: BTreeMap::from([(
                "room-recipe".to_string(),
                item("room-recipe", vec![("titanium", 2), ("glass", 1)]),
            )]),
        };
        let pieces = vec![
            Piece {
                tech: "BaseRoom".into(),
                name: "Room".into(),
                recipe_id: "room-recipe".into(),
                ..Default::default()
            },
            Piece {
                tech: "BasePartition".into(),
                name: "Partition".into(),
                recipe_id: "missing-recipe".into(),
                ..Default::default()
            },
        ];
        let techs: Vec<String> = ["BaseRoom", "BaseRoom", "BasePartition", "Nope"]
            .iter()
            .map(|tech| tech.to_string())
            .collect();
        let (selected, unknown, seconds) = material_counts(&catalog, &pieces, techs.iter());
        assert_eq!(selected["room-recipe"], 2);
        assert_eq!(seconds, 6);
        assert_eq!(unknown.values().sum::<u64>(), 2);
    }

    #[test]
    fn profile_switch_checkpoint_preserves_workspace_and_id_allocator() {
        let root =
            std::env::temp_dir().join(format!("atlas-profile-workspace-{}", std::process::id()));
        let mut planner = Planner::new(root.join("data"), root.join("state"));
        planner.plan.daylight = 0.35;
        planner.next_id = 99;
        planner.checkpoint_workspace().unwrap();
        let restored = Planner::new(root.join("data"), root.join("state"));
        assert_eq!(restored.plan.daylight, 0.35);
        assert_eq!(restored.next_id, 99);
        let other = Planner::new(root.join("data"), root.join("other-game"));
        assert_eq!(other.plan.daylight, 1.0);
        assert_eq!(other.next_id, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn working_plan_and_view_options_survive_restart() {
        let root = std::env::temp_dir().join(format!(
            "atlas-planner-restart-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let state = root.join("state");
        // Fresh install defaults: floor plan and interior on.
        let mut planner = Planner::new(root.join("data"), state.clone());
        assert!(planner.show_floor_plan);
        assert!(planner.floorplan_state.show_interior);
        // First-session plan: no workspace file exists yet, and
        // the edit autosaves it without an explicit save.
        let before = planner.plan.clone();
        planner.plan.placements.push(Placement {
            id: 1,
            base_id: 1,
            tech: "BaseRoom".into(),
            ..Default::default()
        });
        planner.plan.attachments.push(Attachment {
            id: 2,
            parent_id: 1,
            tech: "Fabricator".into(),
            ..Default::default()
        });
        planner.plan.disabled_partitions.push(Attachment {
            id: 3,
            parent_id: 1,
            tech: "BasePartition".into(),
            ..Default::default()
        });
        planner.plan.free_placements.push(FreePlacement {
            id: 4,
            base_id: 1,
            tech: "SolarPanel".into(),
            ..Default::default()
        });
        planner.plan.depth = 123.0;
        planner.record_edit(before);
        assert!(state.join("planner-workspace.json").is_file());
        // Explicit choices, including turning the new defaults
        // off, persist through the exit checkpoint.
        planner.set_show_floor_plan(false);
        planner.set_floorplan_show_interior(false);
        planner.floorplan_state.selected_level = Some(2);
        planner.level = -3;
        planner.yaw = 1;
        planner.show_ghost = false;
        planner.view.textures = false;
        planner.checkpoint_if_resumed();
        let restored = Planner::new(root.join("data"), state.clone());
        assert_eq!(restored.plan.placements.len(), 1);
        // Legacy disabled partitions fold back into attachments
        // on load, as on every other load path.
        assert_eq!(restored.plan.attachments.len(), 2);
        assert!(restored.plan.disabled_partitions.is_empty());
        assert_eq!(restored.plan.free_placements.len(), 1);
        assert_eq!(restored.plan.depth, 123.0);
        assert!(!restored.show_floor_plan);
        assert!(!restored.floorplan_state.show_interior);
        assert_eq!(restored.floorplan_state.selected_level, Some(2));
        assert_eq!(restored.level, -3);
        assert_eq!(restored.yaw, 1);
        assert!(!restored.show_ghost);
        assert!(!restored.view.textures);
        assert!(restored.view.transparency);
        // Corrupt view options fall back to defaults and are
        // backed up, not overwritten in place.
        std::fs::write(state.join("planner-view.json"), "not json").unwrap();
        let _ = crate::persistence::take_notices();
        let fallback = Planner::new(root.join("data"), state.clone());
        assert!(fallback.show_floor_plan);
        assert!(fallback.floorplan_state.show_interior);
        assert!(
            std::fs::read_dir(&state).unwrap().flatten().any(|e| e
                .file_name()
                .to_string_lossy()
                .contains("planner-view.json.corrupt-")),
            "corrupt view options must be backed up"
        );
        let _ = crate::persistence::take_notices();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_workspace_is_backed_up_and_next_id_repaired() {
        let root = std::env::temp_dir().join(format!(
            "atlas-workspace-invalid-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let state = root.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let workspace = state.join("planner-workspace.json");
        // Duplicate placement IDs: parses, but semantically invalid.
        std::fs::write(
            &workspace,
            r#"[{"placements":[{"id":7,"tech":"BaseRoom"},{"id":7,"tech":"BaseRoom"}],"attachments":[],"disabled_partitions":[],"depth":0,"daylight":1,"base_names":{},"gathered":[]},8]"#,
        )
        .unwrap();
        let _ = crate::persistence::take_notices();
        let planner = Planner::new(root.join("data"), state.clone());
        assert!(planner.plan.placements.is_empty());
        assert!(!workspace.exists(), "invalid original moved aside");
        assert!(
            std::fs::read_dir(&state)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().contains(".corrupt-")),
            "invalid workspace must be backed up"
        );
        assert!(
            crate::persistence::take_notices()
                .iter()
                .any(|n| n.contains("planner-workspace.json")),
            "invalid workspace must be reported"
        );
        // Allocator at/below a live ID (and zero) is repaired past it.
        std::fs::write(
            &workspace,
            r#"[{"placements":[{"id":7,"base_id":9,"tech":"BaseRoom"}],"attachments":[{"id":12,"parent_id":7,"tech":"Fabricator"}],"disabled_partitions":[],"depth":0,"daylight":1,"base_names":{"9":"Home"},"gathered":[]},0]"#,
        )
        .unwrap();
        let planner = Planner::new(root.join("data"), state.clone());
        assert_eq!(planner.next_id, 13);
        let _ = crate::persistence::take_notices();
        std::fs::remove_dir_all(root).unwrap();
    }

    fn key_event(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }
    #[test]
    fn planner_sidebars_can_be_dragged_smaller_with_large_text() {
        fn draw(
            app: &mut Planner,
            ctx: &egui::Context,
            events: Vec<egui::Event>,
        ) -> egui::FullOutput {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 850.),
                    )),
                    time: Some(ctx.input(|i| i.time) + 1. / 60.),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.sidebars(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.label("3D Canvas");
                    });
                },
            )
        }
        fn panel(ctx: &egui::Context, id: &str) -> egui::Rect {
            egui::containers::panel::PanelState::load(ctx, egui::Id::new(id))
                .unwrap()
                .rect
        }
        fn drag(app: &mut Planner, ctx: &egui::Context, from: egui::Pos2, to: egui::Pos2) {
            draw(app, ctx, vec![egui::Event::PointerMoved(from)]);
            draw(
                app,
                ctx,
                vec![egui::Event::PointerButton {
                    pos: from,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            draw(app, ctx, vec![egui::Event::PointerMoved(to)]);
            draw(app, ctx, vec![]);
            draw(
                app,
                ctx,
                vec![egui::Event::PointerButton {
                    pos: to,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            draw(app, ctx, vec![]);
            draw(app, ctx, vec![]);
        }
        let root =
            std::env::temp_dir().join(format!("atlas-sidebar-resize-{}", std::process::id()));
        let mut app = Planner::new(root.join("data"), root.join("state"));
        // A long catalogue name with an integrity value, selected
        // and searched so its row and the Placing badge are on
        // screen: both used to hold the panel at content width.
        app.data.pieces = vec![Piece {
            tech: "LongPiece".into(),
            name: "Very Long Catalogue Piece Name That Cannot Fit".into(),
            category: vec!["Base Pieces".into()],
            mesh: "test.atlasmesh".into(),
            integrity: 1.5,
            ..Default::default()
        }]
        .into();
        app.selected_piece = Some("LongPiece".into());
        app.search = "very".into();
        let ctx = egui::Context::default();
        ctx.style_mut(|s| s.animation_time = 0.);
        crate::apply_atlas_theme(&ctx, 26.);
        draw(&mut app, &ctx, vec![]);
        draw(&mut app, &ctx, vec![]);
        // Dragging past the minimum (but not past the hide
        // threshold) stops at the shared sidebar floor, not at
        // the content width: no snap-back and no unpainted gap
        // beside the canvas.
        let left = panel(&ctx, "base-options");
        drag(
            &mut app,
            &ctx,
            egui::pos2(left.right(), 200.),
            egui::pos2(120., 200.),
        );
        let left = panel(&ctx, "base-options");
        assert!(
            (left.width() - crate::ui_polish::LIST_SIDEBAR.min).abs() <= 1.,
            "Left sidebar snapped to content width: {left:?}"
        );
        let right = panel(&ctx, "base-requirements");
        drag(
            &mut app,
            &ctx,
            egui::pos2(right.left(), 200.),
            egui::pos2(1400. - 160., 200.),
        );
        let right = panel(&ctx, "base-requirements");
        assert!(
            (right.width() - crate::ui_polish::INSPECTOR_SIDEBAR.min).abs() <= 1.,
            "Right sidebar snapped to content width: {right:?}"
        );
        // Resizing remains bidirectional after the content has been narrowed.
        drag(
            &mut app,
            &ctx,
            egui::pos2(left.right(), 200.),
            egui::pos2(400., 200.),
        );
        assert!((panel(&ctx, "base-options").width() - 400.).abs() <= 1.);
        drag(
            &mut app,
            &ctx,
            egui::pos2(400., 200.),
            egui::pos2(120., 200.),
        );
        drag(
            &mut app,
            &ctx,
            egui::pos2(right.left(), 200.),
            egui::pos2(1400. - 480., 200.),
        );
        assert!((panel(&ctx, "base-requirements").width() - 480.).abs() <= 1.);
        drag(
            &mut app,
            &ctx,
            egui::pos2(1400. - 480., 200.),
            egui::pos2(1400. - 160., 200.),
        );
        // The chosen widths persist through redraws and changes in reading size.
        crate::apply_atlas_theme(&ctx, 18.);
        draw(&mut app, &ctx, vec![]);
        crate::apply_atlas_theme(&ctx, 26.);
        draw(&mut app, &ctx, vec![]);
        assert!(
            (panel(&ctx, "base-options").width() - crate::ui_polish::LIST_SIDEBAR.min).abs() <= 1.
        );
        assert!(
            (panel(&ctx, "base-requirements").width() - crate::ui_polish::INSPECTOR_SIDEBAR.min)
                .abs()
                <= 1.
        );
        // At minimum width and large text the name cuts off with
        // an ellipsis and the integrity box stays one line inside
        // the panel, however heavily both truncate.
        let output = draw(&mut app, &ctx, vec![]);
        let left = panel(&ctx, "base-options");
        let mut truncated = false;
        let mut integrity_inside = true;
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                if text.galley.text().contains('\u{2026}') {
                    truncated = true;
                }
                if text.galley.text().starts_with("+1") {
                    assert_eq!(text.galley.rows.len(), 1);
                    integrity_inside = text.pos.x + text.galley.size().x <= left.right() + 1.;
                }
            }
        }
        assert!(truncated, "catalogue name did not truncate");
        assert!(integrity_inside, "integrity box escaped the panel");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn left_panel_sections_are_separate_resizable_and_auto_fit() {
        fn draw(
            app: &mut Planner,
            ctx: &egui::Context,
            events: Vec<egui::Event>,
        ) -> egui::FullOutput {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 900.),
                    )),
                    time: Some(ctx.input(|i| i.time) + 1. / 60.),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.sidebars(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.label("3D Canvas");
                    });
                },
            )
        }
        fn text_pos(output: &egui::FullOutput, text: &str) -> Option<egui::Pos2> {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(shape) if shape.galley.text() == text => Some(shape.pos),
                _ => None,
            })
        }
        fn dividers(output: &egui::FullOutput) -> Vec<f32> {
            // Section drag dividers are the wide horizontal lines in
            // the left panel, one under each resizable section.
            let mut ys: Vec<f32> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::LineSegment { points, .. }
                        if points[0].x < 40. && (points[1].x - points[0].x) > 200. =>
                    {
                        Some(points[0].y)
                    }
                    _ => None,
                })
                .collect();
            ys.sort_by(f32::total_cmp);
            ys.dedup_by(|a, b| (*a - *b).abs() < 2.);
            ys
        }
        let root = std::env::temp_dir().join(format!("atlas-left-sections-{}", std::process::id()));
        let mut app = Planner::new(root.join("data"), root.join("state"));
        app.search = "room".into();
        app.selected_piece = Some("BaseRoom".into());
        let ctx = egui::Context::default();
        ctx.style_mut(|s| s.animation_time = 0.);
        crate::apply_atlas_theme(&ctx, 14.);
        draw(&mut app, &ctx, vec![]);
        let output = draw(&mut app, &ctx, vec![]);
        // Options, Base plans and Catalogue are three separate
        // sections, each with its own drag divider.
        let options = text_pos(&output, "Options").expect("Options header");
        let plans = text_pos(&output, "Base Plans").expect("Base plans header");
        let catalogue = text_pos(&output, "Catalogue").expect("Catalogue header");
        assert!(options.y < plans.y && plans.y < catalogue.y);
        assert!(text_pos(&output, "Placement Preview").is_some());
        // Manage Data, the last Options row, sits fully above the
        // Base Plans header: no clipping or auto-fit overlap.
        let manage = text_pos(&output, "Manage Data").expect("Manage Data button");
        assert!(
            manage.y + 24. < plans.y,
            "Manage Data {manage:?} overlaps Base Plans {plans:?}"
        );
        // Base plans still starts closed, as before the split.
        assert!(text_pos(&output, "Save Whole Plan…").is_none());
        let lines = dividers(&output);
        assert!(lines.len() >= 3, "section dividers: {lines:?}");
        // Opening Base plans auto-fits around its short list instead
        // of reserving the old fixed-height blank list area: the
        // Catalogue header stays close below it.
        let click = plans + egui::vec2(30., 6.);
        draw(&mut app, &ctx, vec![egui::Event::PointerMoved(click)]);
        draw(
            &mut app,
            &ctx,
            vec![egui::Event::PointerButton {
                pos: click,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        draw(
            &mut app,
            &ctx,
            vec![egui::Event::PointerButton {
                pos: click,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        draw(&mut app, &ctx, vec![]);
        let output = draw(&mut app, &ctx, vec![]);
        let plans_open = text_pos(&output, "Base Plans").unwrap();
        let catalogue_open = text_pos(&output, "Catalogue").unwrap();
        assert!(text_pos(&output, "Save Whole Plan…").is_some());
        assert!(
            catalogue_open.y - plans_open.y < 240.,
            "Base plans section height {}",
            catalogue_open.y - plans_open.y
        );
        // Dragging the Options divider resizes that section and
        // pushes the sections below it down (persisted height).
        let lines = dividers(&output);
        let start = egui::pos2(160., lines[0]);
        let end = start + egui::vec2(0., 70.);
        draw(&mut app, &ctx, vec![egui::Event::PointerMoved(start)]);
        draw(
            &mut app,
            &ctx,
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        draw(&mut app, &ctx, vec![egui::Event::PointerMoved(end)]);
        draw(
            &mut app,
            &ctx,
            vec![egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let output = draw(&mut app, &ctx, vec![]);
        let plans_dragged = text_pos(&output, "Base Plans").unwrap();
        assert!(
            plans_dragged.y > plans_open.y + 35.,
            "Options drag: {} -> {}",
            plans_open.y,
            plans_dragged.y
        );
        // Splitting the sections kept catalogue search and selection.
        assert_eq!(app.search, "room");
        assert_eq!(app.selected_piece.as_deref(), Some("BaseRoom"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn map_snapshot_is_frozen_named_and_depth_signed() {
        let root =
            std::env::temp_dir().join(format!("atlas-planner-map-snapshot-{}", std::process::id()));
        let mut app = Planner::new(root.join("data"), root.join("state"));
        // Empty plan queues nothing.
        assert!(app.map_snapshot().is_none());
        assert!(!app.queue_map_snapshot());
        assert!(!app.has_pending_map_snapshots());

        app.plan.placements.push(Placement {
            id: 1,
            base_id: 9,
            tech: "BaseRoom".into(),
            position: [10., 0., 20.],
            ..Default::default()
        });
        app.plan.attachments.push(Attachment {
            id: 2,
            parent_id: 1,
            tech: "Fabricator".into(),
            ..Default::default()
        });
        app.plan.disabled_partitions.push(Attachment {
            id: 3,
            parent_id: 1,
            tech: "Partition".into(),
            ..Default::default()
        });
        app.plan.free_placements.push(FreePlacement {
            id: 4,
            base_id: 9,
            tech: "SolarPanel".into(),
            ..Default::default()
        });
        app.plan.depth = 42.;
        app.plan.base_names.insert(9, "Home".into());

        assert!(app.queue_map_snapshot());
        assert!(app.has_pending_map_snapshots());
        let mut queued = app.take_pending_map_snapshots();
        assert_eq!(queued.len(), 1);
        assert!(!app.has_pending_map_snapshots());
        let snapshot = queued.pop_front().unwrap();
        assert_eq!(snapshot.name, "Home");
        // Planner depth is positive metres below the surface;
        // the Map stores signed world Y.
        assert_eq!(snapshot.depth, -42.);
        assert_eq!(snapshot.placements.len(), 1);
        // Disabled partitions fold into the attachments.
        assert_eq!(
            snapshot
                .attachments
                .iter()
                .map(|a| a.id)
                .collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(snapshot.free_placements.len(), 1);

        // Later planner edits never update the frozen copy.
        app.plan.placements[0].position[0] = 999.;
        app.plan.placements.clear();
        app.plan.attachments.clear();
        app.plan.depth = 7.;
        assert_eq!(snapshot.placements[0].position[0], 10.);
        assert_eq!(snapshot.attachments.len(), 2);
        assert_eq!(snapshot.depth, -42.);

        // Zero or several base names fall back to Base Plan, and
        // surface depth stays unsigned zero.
        app.plan.placements.push(Placement {
            id: 5,
            tech: "BaseRoom".into(),
            ..Default::default()
        });
        app.plan.depth = 0.;
        app.plan.base_names.insert(10, "Other".into());
        let snapshot = app.map_snapshot().unwrap();
        assert_eq!(snapshot.name, "Base Plan");
        assert_eq!(snapshot.depth, 0.);
        assert!(!snapshot.depth.is_sign_negative());
        app.plan.base_names.clear();
        assert_eq!(app.map_snapshot().unwrap().name, "Base Plan");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn selection_and_operating_assumptions_keep_cached_geometry() {
        let root = std::env::temp_dir().join(format!("atlas-planner-cache-{}", std::process::id()));
        let mut app = Planner::new(root.join("data"), root.join("state"));
        app.data.pieces = vec![Piece {
            tech: "Room".into(),
            kind: "base_cell".into(),
            cell_type: "Room".into(),
            grid_cells: vec![[0, 0, 0]],
            mesh: "test.atlasmesh".into(),
            ..Default::default()
        }]
        .into();
        app.plan.placements.push(Placement {
            id: 1,
            tech: "Room".into(),
            ..Default::default()
        });
        app.instances();
        let key = app.derived.borrow().geometry_key;
        let snapshot = app.plan.clone();
        app.selected_ids.insert(1);
        let selected = app.instances();
        // Unchanged selection shares the cached Arc, no per-frame clone.
        assert!(Arc::ptr_eq(&selected, &app.instances()));
        assert_eq!(app.derived.borrow().geometry_key, key);
        assert!(
            selected
                .iter()
                .all(|i| i.color == crate::ui_polish::color_tint(crate::ui_polish::ACCENT()))
        );
        app.plan.depth = 300.;
        app.instances();
        assert_eq!(app.derived.borrow().geometry_key, key);
        assert_eq!(app.plan.placements.version(), snapshot.placements.version());
        app.plan.placements[0].position[0] = 5.;
        app.instances();
        assert_ne!(app.derived.borrow().geometry_key, key);
        assert_eq!(snapshot.placements[0].position[0], 0.);
        let legacy: Plan = serde_json::from_value(
            serde_json::json!({"selected":1,"selected_ids":[1],"placements":[]}),
        )
        .unwrap();
        assert!(legacy.placements.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn layer_shortcuts_work_after_a_catalog_button_has_focus() {
        let root = std::env::temp_dir().join("atlas-planner-shortcut-fixture");
        let mut app = Planner::new(root.clone(), root);
        let ctx = egui::Context::default();
        let button = egui::Id::new("catalog-button");
        ctx.memory_mut(|m| m.request_focus(button));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![key_event(egui::Key::ArrowUp)],
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
        assert_eq!(app.level, 1);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![key_event(egui::Key::ArrowDown)],
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
        assert_eq!(app.level, 0);
    }
    #[test]
    fn layer_shortcuts_do_not_intercept_search_editing() {
        let root = std::env::temp_dir().join("atlas-planner-text-shortcut-fixture");
        let mut app = Planner::new(root.clone(), root);
        let ctx = egui::Context::default();
        let id = egui::Id::new("planner-search-test");
        let _ = ctx.run(
            egui::RawInput {
                events: vec![key_event(egui::Key::ArrowUp)],
                ..Default::default()
            },
            |ctx| {
                egui::TextEdit::store_state(ctx, id, egui::text_edit::TextEditState::default());
                ctx.memory_mut(|m| m.request_focus(id));
                app.shortcuts(ctx);
            },
        );
        assert_eq!(app.level, 0);
    }
    #[test]
    fn escape_cancels_tool_and_selection() {
        let root = std::env::temp_dir().join("atlas-planner-escape-fixture");
        let mut app = Planner::new(root.clone(), root);
        app.selected_piece = Some("BaseRoom".into());
        app.selected = Some(1);
        app.inspect = true;
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![key_event(egui::Key::Escape)],
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
        assert!(app.selected_piece.is_none());
        assert!(app.selected.is_none());
        assert!(!app.inspect);
    }
    #[test]
    fn interior_groups_are_available_in_catalog() {
        for group in ["InteriorModules", "Miscellaneous"] {
            let mut piece = Piece::default();
            piece
                .extra
                .insert("builder_group".into(), serde_json::json!(group));
            assert!(Planner::catalog_piece_visible(&piece));
        }
        let piece = Piece {
            category: vec!["Base Pieces".into()],
            ..Default::default()
        };
        assert!(Planner::catalog_piece_visible(&piece));
    }
    #[test]
    fn empty_optional_body_does_not_hide_a_placed_model() {
        let root = std::env::temp_dir().join("atlas-planner-no-import-fixture");
        let mut app = Planner::new(root.clone(), root);
        let mut piece = Piece {
            tech: "TestFoundation".into(),
            mesh: "base-planner-models/foundation.bin".into(),
            cell_type: "Foundation".into(),
            grid_cells: vec![[0, 0, 0]],
            ..Default::default()
        };
        piece
            .extra
            .insert("body_mesh".into(), serde_json::json!(""));
        app.data.pieces = vec![piece].into();
        *app.plan.placements = vec![Placement {
            id: 1,
            tech: "TestFoundation".into(),
            ..Default::default()
        }];
        let scene = app.instances();
        assert_eq!(scene.len(), 1);
        assert_eq!(scene[0].mesh, "base-planner-models/foundation.bin");
    }

    #[test]
    fn a_fitted_wall_replaces_only_its_own_closed_panel() {
        let root = std::env::temp_dir().join("atlas-planner-no-import-fixture");
        let mut app = Planner::new(root.clone(), root);
        let mut room = Piece {
            tech: "TestRoom".into(),
            mesh: "base-planner-models/full.bin".into(),
            cell_type: "Room".into(),
            grid_cells: vec![[0, 0, 0]],
            ..Default::default()
        };
        room.extra.insert(
            "body_mesh".into(),
            serde_json::json!("base-planner-models/body.bin"),
        );
        room.extra.insert(
            "mesh_parts".into(),
            serde_json::json!([
                {"mesh":"base-planner-models/wall0.bin","role":"wall","wall_slot":0},
                {"mesh":"base-planner-models/wall1.bin","role":"wall","wall_slot":1},
                {"mesh":"base-planner-models/roof.bin","role":"roof"}
            ]),
        );
        let window = Piece {
            tech: "TestWindow".into(),
            kind: "face".into(),
            occupancy: "wall".into(),
            ..Default::default()
        };
        app.data.pieces = vec![room, window].into();
        *app.plan.placements = vec![Placement {
            id: 1,
            tech: "TestRoom".into(),
            ..Default::default()
        }];
        *app.plan.attachments = vec![Attachment {
            id: 2,
            parent_id: 1,
            tech: "TestWindow".into(),
            wall_slot: Some(0),
            ..Default::default()
        }];
        let scene = app.instances();
        let names: BTreeSet<_> = scene.iter().map(|i| i.mesh.as_str()).collect();
        assert!(names.contains("base-planner-models/body.bin"));
        assert!(names.contains("base-planner-models/wall1.bin"));
        assert!(names.contains("base-planner-models/roof.bin"));
        assert!(!names.contains("base-planner-models/wall0.bin"));
        assert!(!names.contains("base-planner-models/full.bin"));
        let mut pieces = app.data.pieces.to_vec();
        pieces[0].cell_type = "LargeRoom".into();
        pieces[0].walls = vec![rules::Connector {
            normal: [0, 0, -1],
            ..Default::default()
        }];
        pieces[1].tech = "BaseFiltrationMachine".into();
        app.plan.attachments[0].tech = "BaseFiltrationMachine".into();
        app.data.pieces = pieces.clone().into();
        assert!(
            app.build_instances()
                .iter()
                .any(|i| i.mesh == "base-planner-models/wall0.bin")
        );
        pieces[1].extra.insert(
            "mesh_variants".into(),
            serde_json::json!({"LargeRoom":"large-filter"}),
        );
        app.data.pieces = pieces.into();
        let scene = app.build_instances();
        assert!(
            !scene
                .iter()
                .any(|i| i.mesh == "base-planner-models/wall0.bin")
        );
        assert!(scene.iter().any(|i| i.mesh == "large-filter"));
    }
    #[test]
    fn glass_dome_swaps_interior_ceiling_for_interior_glass_shell() {
        let root = std::env::temp_dir().join("atlas-planner-dome-fixture");
        let mut app = Planner::new(root.clone(), root);
        let mut room = Piece {
            tech: "BaseRoom".into(),
            cell_type: "Room".into(),
            grid_cells: vec![[0, 0, 0]],
            ..Default::default()
        };
        room.extra
            .insert("body_mesh".into(), serde_json::json!("body"));
        room.extra.insert(
            "mesh_parts".into(),
            serde_json::json!([
                {"mesh":"outer-top","role":"roof"},
                {"mesh":"inside-top","role":"interior_roof"},
                {"mesh":"inside-top-glass","role":"interior_roof_glass"},
                {"mesh":"ceiling-cover","role":"ceiling_cover","cell":[0,0,0]},
                {"mesh":"floor-cover","role":"floor_cover","cell":[0,0,0]}
            ]),
        );
        let dome = Piece {
            tech: "BaseGlassDome".into(),
            occupancy: "ceiling".into(),
            mesh: "dome".into(),
            ..Default::default()
        };
        app.data.pieces = vec![room, dome].into();
        *app.plan.placements = vec![Placement {
            id: 1,
            tech: "BaseRoom".into(),
            ..Default::default()
        }];
        let names = |app: &Planner| {
            app.build_instances()
                .iter()
                .map(|i| i.mesh.clone())
                .collect::<BTreeSet<_>>()
        };
        let plain = names(&app);
        assert!(plain.contains("outer-top") && plain.contains("inside-top"));
        assert!(plain.contains("ceiling-cover") && plain.contains("floor-cover"));
        assert!(!plain.contains("inside-top-glass"));
        *app.plan.attachments = vec![Attachment {
            id: 2,
            parent_id: 1,
            tech: "BaseGlassDome".into(),
            wall_slot: Some(0),
            ..Default::default()
        }];
        let domed = names(&app);
        assert!(domed.contains("inside-top-glass") && domed.contains("dome"));
        assert!(!domed.contains("outer-top") && !domed.contains("inside-top"));
        // Solid Above faces are skipped under a dome, so no
        // ceiling squares float below it; floor squares stay.
        assert!(!domed.contains("ceiling-cover") && domed.contains("floor-cover"));
    }
    #[test]
    fn ordered_removal_defaults_on_and_cascades_when_off() {
        let root = std::env::temp_dir().join(format!(
            "atlas-planner-ordered-removal-fixture-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let mut app = Planner::new(root.clone(), root.clone());
        app.data.pieces = vec![
            Piece {
                tech: "BaseRoom".into(),
                cell_type: "Room".into(),
                grid_cells: vec![[0, 0, 0]],
                ..Default::default()
            },
            Piece {
                tech: "BaseWindow".into(),
                occupancy: "wall".into(),
                ..Default::default()
            },
        ]
        .into();
        *app.plan.placements = vec![Placement {
            id: 1,
            tech: "BaseRoom".into(),
            ..Default::default()
        }];
        *app.plan.attachments = vec![Attachment {
            id: 2,
            parent_id: 1,
            tech: "BaseWindow".into(),
            wall_slot: Some(0),
            ..Default::default()
        }];
        app.selected = Some(1);
        app.selected_ids = [1, 2].into();
        // Default on: the window must go first.
        assert!(app.ordered_removal);
        assert!(!app.remove_components(&[1].into()));
        assert_eq!(app.plan.placements.len(), 1);
        assert_eq!(app.plan.attachments.len(), 1);
        // Off: one removal takes room and window, clears the
        // selection, and is a single undo/redo step.
        app.set_ordered_removal(false);
        app.set_show_floor_plan(true);
        let before = app.plan.clone();
        assert!(app.remove_components(&[1].into()));
        app.record_edit(before);
        assert!(app.plan.placements.is_empty() && app.plan.attachments.is_empty());
        assert!(app.selected.is_none() && app.selected_ids.is_empty());
        app.automation_history(false).unwrap();
        assert_eq!(app.plan.placements.len(), 1);
        assert_eq!(app.plan.attachments.len(), 1);
        app.automation_history(true).unwrap();
        assert!(app.plan.placements.is_empty() && app.plan.attachments.is_empty());
        // Both view options persist together.
        let reloaded = Planner::new(root.clone(), root);
        assert!(!reloaded.ordered_removal && reloaded.show_floor_plan);
    }
    #[test]
    fn reactor_under_dome_and_stacked_room_covers() {
        let root = std::env::temp_dir().join("atlas-planner-reactor-dome-fixture");
        let mut app = Planner::new(root.clone(), root);
        let mut room = Piece {
            tech: "BaseRoom".into(),
            cell_type: "Room".into(),
            grid_cells: vec![[0, 0, 0]],
            center_slots: 1,
            ..Default::default()
        };
        room.extra
            .insert("body_mesh".into(), serde_json::json!("body"));
        room.extra.insert(
            "mesh_parts".into(),
            serde_json::json!([
                {"mesh":"ceiling-cover","role":"ceiling_cover","cell":[0,0,0]},
                {"mesh":"floor-cover","role":"floor_cover","cell":[0,0,0]}
            ]),
        );
        let dome = Piece {
            tech: "BaseGlassDome".into(),
            occupancy: "ceiling".into(),
            mesh: "dome".into(),
            ..Default::default()
        };
        let mut reactor = Piece {
            tech: "BaseNuclearReactor".into(),
            occupancy: "center".into(),
            mesh: "reactor".into(),
            ..Default::default()
        };
        reactor.extra.insert(
            "mesh_variants".into(),
            serde_json::json!({"UnderDome": "reactor-under-dome"}),
        );
        app.data.pieces = vec![room, dome, reactor].into();
        *app.plan.placements = vec![
            Placement {
                id: 1,
                tech: "BaseRoom".into(),
                ..Default::default()
            },
            Placement {
                id: 2,
                tech: "BaseRoom".into(),
                position: [0., 3.5, 0.],
                ..Default::default()
            },
        ];
        *app.plan.attachments = vec![Attachment {
            id: 3,
            parent_id: 1,
            tech: "BaseNuclearReactor".into(),
            wall_slot: Some(0),
            ..Default::default()
        }];
        let names = |app: &Planner| {
            app.build_instances()
                .iter()
                .map(|i| i.mesh.clone())
                .collect::<Vec<_>>()
        };
        // Stacked rooms: interior floor/ceiling cover squares render
        // on both sides of the boundary (lower ceiling, upper floor);
        // plain reactor top without a dome.
        let stacked = names(&app);
        assert_eq!(stacked.iter().filter(|m| *m == "ceiling-cover").count(), 2);
        assert_eq!(stacked.iter().filter(|m| *m == "floor-cover").count(), 2);
        assert!(stacked.iter().any(|m| m == "reactor"));
        app.plan.attachments.push(Attachment {
            id: 4,
            parent_id: 1,
            tech: "BaseGlassDome".into(),
            wall_slot: Some(0),
            ..Default::default()
        });
        let domed = names(&app);
        assert!(domed.iter().any(|m| m == "reactor-under-dome"));
        assert!(!domed.iter().any(|m| m == "reactor"));
    }
    #[test]
    fn stacked_aquariums_use_hole_shells_and_middle_pieces() {
        let root = std::env::temp_dir().join("atlas-planner-tank-fixture");
        let mut app = Planner::new(root.clone(), root);
        let mut room = Piece {
            tech: "BaseRoom".into(),
            cell_type: "Room".into(),
            grid_cells: (0..3)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            center_slots: 1,
            ..Default::default()
        };
        room.extra
            .insert("body_mesh".into(), serde_json::json!("body"));
        room.extra.insert(
            "mesh_parts".into(),
            serde_json::json!([
                {"mesh":"outer-top","role":"roof"},
                {"mesh":"inside-top","role":"interior_roof"},
                {"mesh":"inside-top-hole","role":"interior_roof_hole"},
                {"mesh":"inside-bottom","role":"interior_floor"},
                {"mesh":"inside-bottom-hole","role":"interior_floor_hole"}
            ]),
        );
        let mut tank = Piece {
            tech: "BaseWaterPark".into(),
            occupancy: "center".into(),
            mesh: "tank".into(),
            ..Default::default()
        };
        tank.extra.insert(
            "mesh_variants".into(),
            serde_json::json!({
                "Room": "tank-top-bottom",
                "Room:Middle:Bottom": "tank-middle-bottom",
                "Room:Top:Middle": "tank-top-middle"
            }),
        );
        app.data.pieces = vec![room, tank].into();
        *app.plan.placements = vec![
            Placement {
                id: 1,
                tech: "BaseRoom".into(),
                ..Default::default()
            },
            Placement {
                id: 2,
                tech: "BaseRoom".into(),
                position: [0., 3.5, 0.],
                ..Default::default()
            },
        ];
        *app.plan.attachments = vec![
            Attachment {
                id: 3,
                parent_id: 1,
                tech: "BaseWaterPark".into(),
                wall_slot: Some(0),
                ..Default::default()
            },
            Attachment {
                id: 4,
                parent_id: 2,
                tech: "BaseWaterPark".into(),
                wall_slot: Some(0),
                ..Default::default()
            },
        ];
        let scene = app.build_instances();
        let count = |name: &str| scene.iter().filter(|i| i.mesh == name).count();
        // One continuous tank: middle ceiling below, middle floor
        // above, hole shells instead of a roof between them.
        assert_eq!(count("tank-middle-bottom"), 1);
        assert_eq!(count("tank-top-middle"), 1);
        assert_eq!(count("inside-top-hole"), 2);
        assert_eq!(count("inside-bottom-hole"), 1);
        assert_eq!(count("inside-top"), 0);
        assert_eq!(count("inside-bottom"), 1);
        assert_eq!(count("outer-top"), 1);
    }
    #[test]
    fn stacked_rooms_keep_interiors_and_hide_only_joining_outer_shells() {
        let root = std::env::temp_dir().join("atlas-planner-stack-fixture");
        let mut app = Planner::new(root.clone(), root);
        let mut room = Piece {
            tech: "Room".into(),
            cell_type: "Room".into(),
            grid_cells: vec![[0, 0, 0]],
            ..Default::default()
        };
        room.extra
            .insert("body_mesh".into(), serde_json::json!("body"));
        room.extra.insert(
            "mesh_parts".into(),
            serde_json::json!([
                {"mesh":"outer-top","role":"roof"},
                {"mesh":"outer-bottom","role":"exterior_floor"},
                {"mesh":"inside-top","role":"interior_roof"},
                {"mesh":"inside-bottom","role":"floor"}
            ]),
        );
        app.data.pieces = vec![room].into();
        *app.plan.placements = vec![
            Placement {
                id: 1,
                tech: "Room".into(),
                ..Default::default()
            },
            Placement {
                id: 2,
                tech: "Room".into(),
                position: [0., 3.5, 0.],
                ..Default::default()
            },
        ];
        let scene = app.instances();
        let count = |name| scene.iter().filter(|i| i.mesh == name).count();
        assert_eq!(count("body"), 2);
        assert_eq!(count("outer-top"), 1);
        assert_eq!(count("outer-bottom"), 1);
        assert_eq!(count("inside-top"), 2);
        assert_eq!(count("inside-bottom"), 2);
        // Match the actual rotated footprint, not just yaw parity/origin.
        for kind in ["LargeRoom", "LargeRoomRotated"] {
            let mut pieces = app.data.pieces.to_vec();
            pieces[0].cell_type = kind.into();
            pieces[0].grid_cells = vec![[0, 0, 0], [1, 0, 0]];
            app.data.pieces = pieces.into();
            app.plan.placements[1].yaw = 2;
            app.plan.placements[1].position[0] = 0.;
            assert_eq!(
                app.build_instances()
                    .iter()
                    .filter(|i| i.mesh == "outer-top")
                    .count(),
                2
            );
            app.plan.placements[1].position[0] = 5.;
            assert_eq!(
                app.build_instances()
                    .iter()
                    .filter(|i| i.mesh == "outer-top")
                    .count(),
                1
            );
        }
    }
    #[test]
    fn underwater_face_variant_matches_parent_and_short_wall() {
        let mut hatch = Piece {
            mesh: "fallback".into(),
            ..Default::default()
        };
        hatch.extra.insert("mesh_variants".into(), serde_json::json!({"Room":"room-wet","Moonpool":"moon-wet","MoonpoolShort":"moon-short-wet"}));
        let room = Piece {
            cell_type: "Room".into(),
            ..Default::default()
        };
        assert_eq!(
            Planner::attachment_mesh(&hatch, Some(&room), None),
            "room-wet"
        );
        let moon = Piece {
            cell_type: "Moonpool".into(),
            walls: vec![rules::Connector {
                normal: [1, 0, 0],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            Planner::attachment_mesh(&hatch, Some(&moon), Some(0)),
            "moon-short-wet"
        );
    }
    #[test]
    fn connecting_faces_use_the_authored_collar_instead_of_closed_wall() {
        let root = std::env::temp_dir().join("atlas-planner-connection-fixture");
        let mut app = Planner::new(root.clone(), root);
        let mut room = Piece {
            tech: "Room".into(),
            cell_type: "Room".into(),
            grid_cells: vec![[0, 0, 0]],
            walls: vec![rules::Connector {
                cell: Some([0, 0, 0]),
                normal: [1, 0, 0],
                kind: "connection".into(),
                ..Default::default()
            }],
            connectors: vec![rules::Connector {
                cell: Some([0, 0, 0]),
                position: [2.5, 0., 0.],
                normal: [1, 0, 0],
                kind: "connection".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        room.extra
            .insert("body_mesh".into(), serde_json::json!("body"));
        room.extra.insert("mesh_parts".into(),serde_json::json!([{"mesh":"wall","connection_mesh":"collar","role":"wall","wall_slot":0}]));
        let neighbor = Piece {
            tech: "Corridor".into(),
            cell_type: "Corridor".into(),
            grid_cells: vec![[0, 0, 0]],
            connectors: vec![rules::Connector {
                position: [-2.5, 0., 0.],
                normal: [-1, 0, 0],
                kind: "connection".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        app.data.pieces = vec![room, neighbor].into();
        *app.plan.placements = vec![
            Placement {
                id: 1,
                tech: "Room".into(),
                ..Default::default()
            },
            Placement {
                id: 2,
                tech: "Corridor".into(),
                position: [5., 0., 0.],
                ..Default::default()
            },
        ];
        let scene = app.instances();
        assert!(scene.iter().any(|i| i.mesh == "collar"));
        assert!(!scene.iter().any(|i| i.mesh == "wall"));
        // Old catalogs without collar geometry retain the panel instead of
        // deleting a complete wall. Reimport supplies the open connection.
        let mut pieces = app.data.pieces.to_vec();
        pieces[0].extra.get_mut("mesh_parts").unwrap()[0]
            .as_object_mut()
            .unwrap()
            .remove("connection_mesh");
        app.data.pieces = pieces.into();
        let scene = app.build_instances();
        assert!(scene.iter().any(|i| i.mesh == "wall"));

        // Corridor wall parts are closed end caps, not room panels. A
        // connected corridor face must drop its cap even though corridors
        // have no separate collar mesh; an unconnected face keeps it.
        let mut corridor = Piece {
            tech: "Corridor".into(),
            cell_type: "Corridor".into(),
            grid_cells: vec![[0, 0, 0]],
            walls: vec![rules::Connector {
                cell: Some([0, 0, 0]),
                position: [-2.5, 0., 0.],
                normal: [-1, 0, 0],
                kind: "connection".into(),
                ..Default::default()
            }],
            connectors: vec![rules::Connector {
                cell: Some([0, 0, 0]),
                position: [-2.5, 0., 0.],
                normal: [-1, 0, 0],
                kind: "connection".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        corridor
            .extra
            .insert("body_mesh".into(), serde_json::json!("corridor-body"));
        corridor.extra.insert(
            "mesh_parts".into(),
            serde_json::json!([{"mesh":"corridor-cap","role":"wall","wall_slot":0}]),
        );
        let mut pieces = app.data.pieces.to_vec();
        pieces[1] = corridor;
        app.data.pieces = pieces.into();
        let scene = app.build_instances();
        assert!(scene.iter().any(|i| i.mesh == "corridor-body"));
        assert!(!scene.iter().any(|i| i.mesh == "corridor-cap"));
        app.plan.placements.retain(|p| p.id == 2);
        let scene = app.build_instances();
        assert!(scene.iter().any(|i| i.mesh == "corridor-cap"));
    }
    #[test]
    fn below_zero_control_room_old_catalogue_connects_on_the_correct_side() {
        let root = std::env::temp_dir().join("atlas-planner-control-room-fixture");
        let mut app = Planner::new(root.clone(), root);
        let room = Piece {
            tech: "BaseRoom".into(),
            cell_type: "Room".into(),
            grid_cells: (0..3)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            connectors: vec![rules::Connector {
                cell: Some([2, 0, 1]),
                position: [12.5, 0., 5.],
                normal: [1, 0, 0],
                kind: "connection".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut control = Piece {
            tech: "BaseControlRoom".into(),
            cell_type: "ControlRoom".into(),
            grid_cells: (0..3)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            walls: vec![
                rules::Connector {
                    cell: Some([0, 0, 1]),
                    position: [0., 0., 5.],
                    normal: [-1, 0, 0],
                    kind: "connection".into(),
                    rotation: 180.,
                    face_types: Vec::new(),
                },
                rules::Connector {
                    cell: Some([2, 0, 1]),
                    position: [10., 0., 5.],
                    normal: [1, 0, 0],
                    kind: "connection".into(),
                    rotation: 0.,
                    face_types: Vec::new(),
                },
            ],
            connectors: vec![
                rules::Connector {
                    cell: Some([0, 0, 1]),
                    position: [-2.5, 0., 5.],
                    normal: [-1, 0, 0],
                    kind: "connection".into(),
                    rotation: 180.,
                    face_types: Vec::new(),
                },
                rules::Connector {
                    cell: Some([2, 0, 1]),
                    position: [12.5, 0., 5.],
                    normal: [1, 0, 0],
                    kind: "connection".into(),
                    rotation: 0.,
                    face_types: Vec::new(),
                },
            ],
            ..Default::default()
        };
        control
            .extra
            .insert("body_mesh".into(), serde_json::json!("control-body"));
        // Pre-fix catalogue layout: west cover fixed, east cover slot 0
        // with a collar baked at the east wall, module geometry slot 1.
        control.extra.insert(
            "mesh_parts".into(),
            serde_json::json!([
                {"mesh":"west-cover","role":"other","wall_slot":null},
                {"mesh":"east-cover","connection_mesh":"east-collar","role":"wall","wall_slot":0},
                {"mesh":"module","role":"wall","wall_slot":1}
            ]),
        );
        app.data.pieces = vec![room, control].into();
        *app.plan.placements = vec![
            Placement {
                id: 1,
                tech: "BaseRoom".into(),
                ..Default::default()
            },
            Placement {
                id: 2,
                tech: "BaseControlRoom".into(),
                position: [15., 0., 0.],
                ..Default::default()
            },
        ];

        assert_eq!(
            rules::blocked_walls(&app.data.pieces, &app.plan.placements, 2),
            std::collections::BTreeSet::from([0])
        );
        let scene = app.build_instances();
        for mesh in ["control-body", "west-cover", "east-cover", "module"] {
            assert!(scene.iter().any(|i| i.mesh == mesh), "missing {mesh}");
        }
        assert!(!scene.iter().any(|i| i.mesh == "east-collar"));
    }
    #[test]
    #[ignore = "requires imported base planner data in ATLAS_TEST_BASE_PLANNER"]
    fn imported_planner_catalog_and_operating_rules_when_fixture_is_supplied() {
        let Some(root) = std::env::var_os("ATLAS_TEST_BASE_PLANNER") else {
            return;
        };
        let root = PathBuf::from(root);
        let mut app = Planner::new(
            root.clone(),
            std::env::temp_dir().join("atlas-planner-fixture-no-state"),
        );
        assert!(app.error.is_none(), "{:?}", app.error);
        assert!(app.data.pieces.len() > 20);
        let room = rules::find_piece(&app.data.pieces, "BaseRoom")
            .unwrap()
            .clone();
        assert_eq!(rules::wall_count(&room), 8);
        assert!(!room.mesh.is_empty());
        assert!(root.join(&room.mesh).is_file());
        let reactor = rules::find_piece(&app.data.pieces, "BaseBioReactor")
            .unwrap()
            .clone();
        app.plan = Plan {
            daylight: 1.,
            depth: 150.,
            placements: vec![Placement {
                id: 1,
                tech: room.key().into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        };
        app.add_attachment(1, &reactor, Some(0));
        assert_eq!(app.plan.attachments.len(), 1);
        assert!(
            rules::interior_allowed(
                &app.data.pieces,
                &app.plan.placements,
                &app.plan.attachments,
                1,
                &reactor,
                Some(0)
            )
            .is_err()
        );
        let power = crate::base_planner_energy::totals(
            &app.data.rules,
            &app.data.pieces,
            &app.plan.placements,
            &app.plan.attachments,
            app.plan.depth,
            1.,
        );
        assert!(power.production > 0.0);
        assert!(power.capacity > 0.0);
        assert!(power.integrity_known);
        assert!(power.unknown.is_empty(), "{:?}", power.unknown);
    }

    #[test]
    fn queued_model_exports_keep_each_bases_snapshot() {
        // Regression: clicking Export 3D for a second base while
        // the first picker/export was active used to reject the
        // second click, so the chosen destination received the
        // first base again. Both snapshots must queue and export.
        let root = std::env::temp_dir().join(format!("atlas-glb-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let models = root.join("data/base-planner-models");
        std::fs::create_dir_all(models.join("textures")).unwrap();
        let mut mesh = b"ATLAS3D1".to_vec();
        mesh.extend_from_slice(&3u32.to_le_bytes());
        mesh.extend_from_slice(&3u32.to_le_bytes());
        for value in [0f32, 0., 0., 1., 1., 0.] {
            mesh.extend_from_slice(&value.to_le_bytes());
        }
        for vertex in [[0f32, 0., 0.], [1., 0., 0.], [0., 1., 0.]] {
            for value in vertex.iter().chain([0., 0., 1.].iter()) {
                mesh.extend_from_slice(&value.to_le_bytes());
            }
        }
        for index in 0..3u32 {
            mesh.extend_from_slice(&index.to_le_bytes());
        }
        std::fs::write(models.join("room.bin"), mesh).unwrap();
        std::fs::write(
            models.join("textures/room.json"),
            serde_json::json!({
                "uv": [[0., 0.], [1., 0.], [0., 1.]],
                "materials": [{"texture": null, "color": [1., 1., 1., 1.]}],
                "batches": [{"start": 0, "count": 3, "material": 0}]
            })
            .to_string(),
        )
        .unwrap();
        let mut app = Planner::new(root.join("data"), root.join("state"));
        app.loaded = true;
        app.error = None;
        app.data.pieces = vec![Piece {
            tech: "Room".into(),
            name: "Room".into(),
            kind: "base_cell".into(),
            cell_type: "Room".into(),
            grid_cells: vec![[0, 0, 0]],
            mesh: "base-planner-models/room.bin".into(),
            ..Default::default()
        }]
        .into();
        let ctx = egui::Context::default();
        // Hold the queue with a fake active export so both clicks
        // land while an export is already in progress.
        let (tx, rx) = std::sync::mpsc::channel();
        app.model_export = Some(rx);
        let plan = |position: [f32; 3]| {
            serde_json::to_value(Plan {
                placements: vec![Placement {
                    id: 1,
                    tech: "Room".into(),
                    position,
                    ..Default::default()
                }]
                .into(),
                ..Default::default()
            })
            .unwrap()
        };
        app.export_shared_model(
            &ctx,
            "Base One".into(),
            plan([0., 0., 0.]),
            root.join("one.glb"),
        )
        .unwrap();
        app.export_shared_model(
            &ctx,
            "Base Two".into(),
            plan([30., 0., 10.]),
            root.join("two.glb"),
        )
        .unwrap();
        assert_eq!(app.pending_models.len(), 2);
        tx.send(Ok("active export done".into())).unwrap();
        let mut messages = Vec::new();
        let started = std::time::Instant::now();
        let deadline = started + std::time::Duration::from_secs(30);
        while messages.len() < 3 && std::time::Instant::now() < deadline {
            if let Some(message) = app.poll_model_export(&ctx) {
                messages.push(message);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            messages.len(),
            3,
            "model exports did not finish after {:?}: {messages:?}",
            started.elapsed()
        );
        assert!(app.pending_models.is_empty());
        let document = |path: &Path| -> serde_json::Value {
            let glb = std::fs::read(path).unwrap();
            let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
            serde_json::from_slice(&glb[20..20 + json_len]).unwrap()
        };
        let one = document(&root.join("one.glb"));
        let two = document(&root.join("two.glb"));
        assert_eq!(one["nodes"][0]["name"], "Base One");
        assert_eq!(two["nodes"][0]["name"], "Base Two");
        assert_eq!(
            one["nodes"][1]["translation"],
            serde_json::json!([0., 0., 0.])
        );
        assert_eq!(
            two["nodes"][1]["translation"],
            serde_json::json!([30., 0., -10.])
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
