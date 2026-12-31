//! User-owned plan library. Saves contain placement records, never game assets.
//! Merging remaps every object/base ID and offsets the incoming footprint, so
//! attachments cannot bind to existing rooms or silently overlap the old base.
use super::rules::Placement;
use super::{Plan, Planner, rules};
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
};

struct ExamplePlan {
    /// Stable marker identity; never rename, or a deleted example
    /// would be seeded again under the new identity.
    id: &'static str,
    file_name: &'static str,
    contents: &'static str,
}
const EXAMPLE_PLANS: &[ExamplePlan] = &[
    ExamplePlan {
        id: "performance-benchmark",
        file_name: "Performance Benchmark - 972 components.json",
        contents: include_str!("../assets/base-plan-benchmark.json"),
    },
    // Same stable id as the original seeding: anyone who already
    // had (or deleted) Floor Plan Test keeps their marker, so it
    // is never overwritten or resurrected; fresh libraries get
    // the game-legal fixture as a loadable plan.
    ExamplePlan {
        id: "floor-plan-test",
        file_name: "Floor Plan Test.json",
        contents: include_str!("../tests/fixtures/base-plan-floor-plan-test.json"),
    },
];

/// Seed each example plan once. A user's own plan with the same
/// filename is never overwritten, and deleting a seeded example
/// does not bring it back: the per-example marker is written either
/// way.
fn seed_example_plans(folder: &Path, enabled: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    for example in EXAMPLE_PLANS {
        let marker = folder.join(format!(".example-{}-initialized", example.id));
        if marker.exists() {
            continue;
        }
        if enabled {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(folder.join(example.file_name))
            {
                Ok(mut file) => file.write_all(example.contents.as_bytes())?,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        std::fs::write(&marker, b"1")?;
    }
    Ok(())
}
const MAX_SAVE_BYTES: u64 = 64 * 1024 * 1024;
/// Component cap shared with companion plan sharing. Planner geometry,
/// energy and grouping work grows faster than linearly in places, so a
/// crafted plan must not be able to make every frame quadratic.
pub(super) const MAX_PLAN_COMPONENTS: usize = 50_000;
const MAX_PLAN_GATHERED: usize = 10_000;
const MAX_TECH_NAME_BYTES: usize = 256;

fn legacy_game() -> String {
    "subnautica".into()
}

#[derive(Serialize, Deserialize)]
struct SavedPlan {
    format: String,
    #[serde(default = "legacy_game")]
    game_id: String,
    version: u32,
    name: String,
    plan: Plan,
}
struct SaveDraft {
    name: String,
    plan: Plan,
}
struct LoadDraft {
    name: String,
    plan: Plan,
    base: Option<u64>,
    confirm_replace: bool,
}
pub(super) struct Library {
    folder: PathBuf,
    files: Vec<PathBuf>,
    save: Option<SaveDraft>,
    load: Option<LoadDraft>,
    rename: Option<(PathBuf, String)>,
    delete: Option<PathBuf>,
    status: crate::ui_polish::TransientStatus,
}
impl Library {
    pub(super) fn new(folder: PathBuf) -> Self {
        let mut library = Self {
            folder,
            files: Vec::new(),
            save: None,
            load: None,
            rename: None,
            delete: None,
            status: Default::default(),
        };
        // Seed each example only once. Never replace a user's copy.
        let seed = seed_example_plans(
            &library.folder,
            crate::game_profile::capabilities().example_plan,
        );
        if let Err(error) = seed {
            library
                .status
                .set(format!("Cannot prepare plan saves: {error}"));
        }
        library.refresh();
        library
    }
    pub(super) fn refresh(&mut self) {
        match std::fs::read_dir(&self.folder) {
            Ok(entries) => {
                self.files = entries
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "json"))
                    .collect();
                // Preserve access to a workspace saved by older versions,
                // without loading or rewriting it automatically.
                if let Some(parent) = self.folder.parent() {
                    let legacy = parent.join("base-plan.json");
                    if legacy.is_file() {
                        self.files.push(legacy);
                    }
                }
                self.files.sort();
            }
            Err(error) => self.status.set(format!("Cannot list saved plans: {error}")),
        }
    }
    pub(super) fn begin_save(&mut self, name: String, plan: Plan) {
        self.save = Some(SaveDraft { name, plan });
    }
    pub(super) fn write_save(&mut self, name: &str, plan: &Plan) -> Result<PathBuf, String> {
        let stem: String = name
            .trim()
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .take(100)
            .collect();
        if stem.trim().is_empty() {
            return Err("Enter a name for the plan.".into());
        }
        let data = serde_json::to_vec_pretty(&SavedPlan {
            format: "atlas-base-plan".into(),
            game_id: crate::game_profile::active().id().into(),
            version: 1,
            name: name.trim().into(),
            plan: plan.clone(),
        })
        .map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&self.folder).map_err(|e| e.to_string())?;
        for suffix in 0..10000 {
            let file_name = if suffix == 0 {
                format!("{stem}.json")
            } else {
                format!("{stem} ({suffix}).json")
            };
            let path = self.folder.join(file_name);
            match crate::persistence::create_new(&path, &data) {
                Ok(()) => return Ok(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.to_string()),
            }
        }
        Err("Too many saved plans with that name.".into())
    }
    fn read_plan(path: &Path) -> Result<(String, Plan), String> {
        let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if metadata.len() > MAX_SAVE_BYTES {
            return Err("This plan exceeds the 64 MB limit.".into());
        }
        if metadata.file_type().is_symlink() {
            return Err("Saved plans must be regular files, not symbolic links.".into());
        }
        let bytes = {
            use std::io::Read;
            let mut stream = std::fs::File::open(path).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            std::io::Read::by_ref(&mut stream)
                .take(MAX_SAVE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() as u64 > MAX_SAVE_BYTES {
                return Err("This plan exceeds the 64 MB limit.".into());
            }
            bytes
        };
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| format!("Cannot read plan: {e}"))?;
        crate::game_profile::validate_game_id(&value, crate::game_profile::active())?;
        // Reject crafted component counts before deserialising clones.
        let plan_value = value.get("plan").unwrap_or(&value);
        let count = |key: &str| {
            plan_value
                .get(key)
                .and_then(|items| items.as_array())
                .map_or(0, Vec::len)
        };
        if count("placements") > MAX_PLAN_COMPONENTS
            || count("attachments") + count("free_placements") + count("disabled_partitions")
                > MAX_PLAN_COMPONENTS
            || count("placements")
                + count("attachments")
                + count("free_placements")
                + count("disabled_partitions")
                > MAX_PLAN_COMPONENTS
        {
            return Err("This plan contains too many components.".into());
        }
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let (name, plan) = if value.get("format").is_some() {
            let saved: SavedPlan = serde_json::from_value(value).map_err(|e| e.to_string())?;
            if saved.format != "atlas-base-plan" {
                return Err("Unsupported base plan format.".into());
            }
            if saved.version > 1 {
                return Err(format!(
                    "This base plan uses format version {}, newer than this build supports (1). Update Atlas to open it.",
                    saved.version
                ));
            }
            if saved.version != 1 {
                return Err("Unsupported base plan format.".into());
            }
            (saved.name, saved.plan)
        } else {
            if !value.get("placements").is_some_and(|v| v.is_array()) {
                return Err("This file is not a base plan.".into());
            }
            (
                name,
                serde_json::from_value(value).map_err(|e| e.to_string())?,
            )
        };
        validate(&plan)?;
        Ok((name, plan))
    }
    pub(super) fn automation_list(&mut self) -> serde_json::Value {
        self.refresh();
        serde_json::json!({"saves":self.files.iter().filter(|p|!p.is_symlink()).map(|p|serde_json::json!({"file":p.file_name().map(|n|n.to_string_lossy()),"name":p.file_stem().map(|n|n.to_string_lossy())})).collect::<Vec<_>>()})
    }
    pub(super) fn automation_read(&mut self, file: &str) -> Result<Plan, String> {
        self.refresh();
        if file.contains(['/', '\\']) || file == "." || file == ".." {
            return Err("Choose a filename from atlas_base_library".into());
        }
        let matches: Vec<_> = self
            .files
            .iter()
            .filter(|p| p.file_name().is_some_and(|n| n == file) && !p.is_symlink())
            .collect();
        if matches.len() != 1 {
            return Err("Saved design not found or its filename is ambiguous".into());
        }
        Self::read_plan(matches[0]).map(|(_, plan)| plan)
    }
    fn open(&mut self, path: &Path) -> Result<(), String> {
        let (name, plan) = Self::read_plan(path)?;
        self.load = Some(LoadDraft {
            name,
            plan,
            base: None,
            confirm_replace: false,
        });
        Ok(())
    }
    fn rename_file(&mut self, path: &Path, name: &str) -> Result<(), String> {
        if path.file_stem().is_some_and(|stem| stem == name.trim()) {
            return Ok(());
        }
        let (_, plan) = Self::read_plan(path)?;
        // Create and flush the renamed copy before removing the original. The
        // save writer reserves a unique filename, so existing plans stay intact.
        let renamed = self.write_save(name, &plan)?;
        if let Err(error) = std::fs::remove_file(path) {
            let _ = std::fs::remove_file(&renamed);
            return Err(error.to_string());
        }
        self.load = None;
        self.refresh();
        Ok(())
    }
}

/// Partitions are ordinary attachments. Plans saved while
/// partition placement was suspended carry them in
/// `disabled_partitions`; fold those back into `attachments` on
/// every load path so they render and count in totals.
#[cfg(test)]
pub(super) fn is_partition(tech: &str) -> bool {
    matches!(tech, "BasePartition" | "BasePartitionDoor")
}
pub(super) fn normalize_partitions(plan: &mut Plan) {
    let disabled: Vec<_> = plan.disabled_partitions.drain(..).collect();
    plan.attachments.extend(disabled);
}

/// Every component that counts against the plan limit, disabled
/// partitions included, so merge/load checks cannot disagree.
pub(super) fn component_count(plan: &Plan) -> usize {
    plan.placements.len()
        + plan.attachments.len()
        + plan.free_placements.len()
        + plan.disabled_partitions.len()
}

pub(super) fn validate(plan: &Plan) -> Result<(), String> {
    if !plan.depth.is_finite()
        || plan.depth.abs() > 100000.
        || !plan.daylight.is_finite()
        || !(0.0..=1.).contains(&plan.daylight)
    {
        return Err("Invalid base depth or sunlight value.".into());
    }
    if component_count(plan) > MAX_PLAN_COMPONENTS {
        return Err("This plan contains too many components.".into());
    }
    if plan.base_names.len() > MAX_PLAN_COMPONENTS
        || plan.base_names.values().any(|n| n.len() > 256)
        || plan.gathered.len() > MAX_PLAN_GATHERED
        || plan.gathered.iter().any(|n| n.len() > MAX_TECH_NAME_BYTES)
    {
        return Err("Invalid base names.".into());
    }
    let mut ids = BTreeSet::new();
    let mut parents = BTreeSet::new();
    for piece in &plan.placements {
        if piece.id == 0
            || piece.id > u64::MAX / 2
            || piece.base_id > u64::MAX / 2
            || !ids.insert(piece.id)
            || piece.tech.is_empty()
            || piece.tech.len() > MAX_TECH_NAME_BYTES
            || piece.yaw > 3
            || piece.charging_capacity.is_some_and(|capacity| {
                !capacity.is_finite() || capacity <= 0.0 || capacity > 100_000.0
            })
            || !piece
                .position
                .iter()
                .all(|v| v.is_finite() && v.abs() < 1_000_000.)
        {
            return Err("Invalid or duplicate base component record.".into());
        }
        parents.insert(piece.id);
    }
    for item in plan.attachments.iter().chain(&plan.disabled_partitions) {
        if item.id == 0
            || item.id > u64::MAX / 2
            || !ids.insert(item.id)
            || !parents.contains(&item.parent_id)
            || item.tech.is_empty()
            || item.tech.len() > MAX_TECH_NAME_BYTES
            || item.fuel.len() > MAX_TECH_NAME_BYTES
            || item.fuel_items > 100_000
        {
            return Err("Invalid interior component or missing parent room.".into());
        }
    }
    for item in &plan.free_placements {
        if item.id == 0
            || item.id > u64::MAX / 2
            || item.base_id > u64::MAX / 2
            || !ids.insert(item.id)
            || item.tech.is_empty()
            || item.tech.len() > MAX_TECH_NAME_BYTES
            || !item
                .position
                .iter()
                .all(|value| value.is_finite() && value.abs() < 1_000_000.)
            || item.normalized_rotation().is_none()
            || !item.temperature.is_finite()
            || item.temperature.abs() > 10_000.
        {
            return Err("Invalid free-standing component record.".into());
        }
    }
    Ok(())
}

/// Resolve both new saves with membership IDs and older plans containing only
/// socket-connected rooms. This keeps individual-base loading backward compatible.
pub(super) fn groups(
    plan: &Plan,
    pieces: &(impl rules::PieceLookup + ?Sized),
) -> Vec<(u64, Vec<u64>)> {
    // Structural cells form bases. A known non-cell placement (solar
    // panel, thermal plant, exterior device) is not its own base: it
    // joins the base its base_id names, or otherwise the nearest
    // structural base, so per-base power simulation sees its output
    // with that base's load. Unknown catalogue entries keep the
    // legacy grouping, since their cell-ness cannot be proven.
    let is_cell = |placement: &Placement| {
        rules::find_piece(pieces, &placement.tech).is_none_or(|piece| piece.is_cell())
    };
    let cells: Vec<Placement> = plan
        .placements
        .iter()
        .filter(|placement| is_cell(placement))
        .cloned()
        .collect();
    let exterior: Vec<&Placement> = plan
        .placements
        .iter()
        .filter(|placement| !is_cell(placement))
        .collect();
    if cells.is_empty() {
        return cell_groups(pieces, &plan.placements);
    }
    let mut result = cell_groups(pieces, &cells);
    for placement in exterior {
        let explicit = (placement.base_id != 0).then(|| {
            result.iter().position(|(key, members)| {
                *key == placement.base_id || members.contains(&placement.base_id)
            })
        });
        let index = match explicit.flatten() {
            Some(index) => index,
            None => {
                let distance_to = |member: &Placement| {
                    let centres: Vec<[f32; 3]> = match rules::find_piece(pieces, &member.tech) {
                        Some(piece) if !piece.grid_cells.is_empty() => {
                            rules::occupied_cells(piece, member)
                                .iter()
                                .map(|cell| {
                                    std::array::from_fn(|axis| {
                                        cell[axis] as f32 * rules::CELL_SIZE[axis]
                                    })
                                })
                                .collect()
                        }
                        _ => vec![member.position],
                    };
                    centres
                        .iter()
                        .map(|centre| {
                            (0..3)
                                .map(|axis| (centre[axis] - placement.position[axis]).powi(2))
                                .sum::<f32>()
                        })
                        .fold(f32::INFINITY, f32::min)
                };
                result
                    .iter()
                    .enumerate()
                    .map(|(index, (_, members))| {
                        let nearest = members
                            .iter()
                            .filter_map(|id| plan.placements.iter().find(|p| p.id == *id))
                            .map(distance_to)
                            .fold(f32::INFINITY, f32::min);
                        (index, nearest)
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(index, _)| index)
                    .unwrap_or(0)
            }
        };
        result[index].1.push(placement.id);
        result[index].1.sort_unstable();
    }
    result
}

fn cell_groups(
    pieces: &(impl rules::PieceLookup + ?Sized),
    placements: &[Placement],
) -> Vec<(u64, Vec<u64>)> {
    let mut edges = rules::connected_pairs(pieces, placements);
    let mut roots = BTreeMap::new();
    for p in placements {
        if p.base_id != 0 {
            if let Some(&first) = roots.get(&p.base_id) {
                edges.push((first, p.id));
            } else {
                roots.insert(p.base_id, p.id);
            }
        }
    }
    let mut adjacency = BTreeMap::<u64, Vec<u64>>::new();
    for (a, b) in edges {
        adjacency.entry(a).or_default().push(b);
        adjacency.entry(b).or_default().push(a);
    }
    let base_ids: BTreeMap<_, _> = placements.iter().map(|p| (p.id, p.base_id)).collect();
    let mut remaining: BTreeSet<_> = placements.iter().map(|p| p.id).collect();
    let mut result = Vec::new();
    while let Some(&first) = remaining.first() {
        let mut todo = vec![first];
        let mut members = Vec::new();
        while let Some(id) = todo.pop() {
            if !remaining.remove(&id) {
                continue;
            }
            members.push(id);
            if let Some(neighbors) = adjacency.get(&id) {
                todo.extend(neighbors);
            }
        }
        members.sort_unstable();
        let key = base_ids
            .get(&first)
            .copied()
            .filter(|&id| id != 0)
            .unwrap_or(first);
        result.push((key, members));
    }
    result
}

fn subset(
    plan: &Plan,
    members: Option<&[u64]>,
    pieces: &(impl rules::PieceLookup + ?Sized),
) -> Plan {
    let mut copy = plan.clone();
    if let Some(members) = members {
        let ids: BTreeSet<_> = members.iter().copied().collect();
        copy.placements.retain(|p| ids.contains(&p.id));
        copy.attachments.retain(|p| ids.contains(&p.parent_id));
        copy.disabled_partitions
            .retain(|p| ids.contains(&p.parent_id));
        copy.gathered.clear();
    }
    let groups = groups(&copy, pieces);
    // Resolve each free placement to its base group before group
    // membership rewrites placement base IDs. A zero base ID is
    // unambiguous only when the copied plan has one base.
    let mut group_by_base = BTreeMap::new();
    for (base, ids) in &groups {
        group_by_base.insert(*base, *base);
        for id in ids {
            group_by_base.entry(*id).or_insert(*base);
        }
    }
    let placement_group: BTreeMap<u64, u64> = groups
        .iter()
        .flat_map(|(base, ids)| ids.iter().map(move |id| (*id, *base)))
        .collect();
    for placement in &copy.placements {
        if placement.base_id != 0
            && let Some(base) = placement_group.get(&placement.id)
        {
            group_by_base.entry(placement.base_id).or_insert(*base);
        }
    }
    let mut free_groups: Vec<Option<u64>> = copy
        .free_placements
        .iter()
        .map(|free| {
            if free.base_id == 0 {
                (groups.len() == 1).then(|| groups[0].0)
            } else {
                group_by_base.get(&free.base_id).copied()
            }
        })
        .collect();
    if members.is_some() {
        let mut retained = Vec::new();
        for (free, group) in copy.free_placements.iter().zip(&free_groups) {
            if group.is_some() {
                retained.push(free.clone());
            }
        }
        copy.free_placements = retained.into();
        free_groups.retain(|group| group.is_some());
    }
    for (free, group) in copy.free_placements.iter_mut().zip(&free_groups) {
        if let Some(base) = group {
            free.base_id = *base;
        }
    }
    let mut names = BTreeMap::new();
    for (index, (base, _ids)) in groups.into_iter().enumerate() {
        names.insert(
            base,
            plan.base_names
                .get(&base)
                .cloned()
                .unwrap_or_else(|| format!("Base {}", index + 1)),
        );
    }
    for p in &mut copy.placements {
        if let Some(base) = placement_group.get(&p.id) {
            p.base_id = *base;
        }
    }
    copy.base_names = names.into();
    copy
}

impl Planner {
    pub(super) fn snapshot(&self, members: Option<&[u64]>) -> Plan {
        subset(&self.plan, members, &self.data.pieces)
    }

    pub(super) fn saved_plans_panel(&mut self, ui: &mut egui::Ui) {
        // Its own resizable/auto-fit section, separate from Catalogue
        // below it (which keeps its section id, so its search,
        // selection, open state and scroll position are untouched).
        // The section body scrolls, so no nested fixed-height list
        // scroll: that reserved a scaled 180px blank area (plus a
        // second scrollbar inset) even for an empty or short list.
        crate::ui_polish::resizable_section_state(
            ui,
            "base-plans-section",
            "Base Plans",
            crate::ui_polish::SECTION_HEIGHT_MD,
            crate::ui_polish::SECTION_MIN_HEIGHT,
            false,
            None,
            |ui| {
                crate::ui_polish::button_group(ui, |ui| {
                    if ui.button("Save Whole Plan…").clicked() {
                        self.library
                            .begin_save("My Base Plan".into(), self.snapshot(None));
                    }
                    if ui.button("Export 3D").clicked() {
                        let plan = self.snapshot(None);
                        let ctx = ui.ctx().clone();
                        self.begin_model_export(&ctx, "My Base Plan".into(), &plan);
                    }
                    if ui.button("Refresh").clicked() {
                        self.library.refresh();
                    }
                });
                crate::ui_polish::path_label(ui, &self.library.folder.display().to_string());
                if self.library.files.is_empty() {
                    crate::ui_polish::empty_state(ui, "No saved base plans yet.");
                }
                for path in self.library.files.clone() {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if crate::ui_polish::base_icon_button(
                                ui,
                                crate::ui_polish::BaseIcon::Remove,
                                "Delete Plan",
                            )
                            .clicked()
                            {
                                self.library.delete = Some(path.clone());
                            }
                            if crate::ui_polish::base_icon_button(
                                ui,
                                crate::ui_polish::BaseIcon::Rename,
                                "Rename Plan",
                            )
                            .clicked()
                            {
                                self.library.rename = Some((
                                    path.clone(),
                                    path.file_stem()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .into_owned(),
                                ));
                            }
                            let name = path.file_stem().unwrap_or_default().to_string_lossy();
                            let display = crate::identifiers::id_label(
                                &name,
                                &path.file_name().unwrap_or_default().to_string_lossy(),
                            );
                            if crate::ui_polish::selectable_row_sized(
                                ui,
                                false,
                                display.clone(),
                                display.as_str(),
                                ui.available_width(),
                                None,
                            )
                            .clicked()
                                && let Err(error) = self.library.open(&path)
                            {
                                self.library.status.set(error);
                            }
                        });
                    });
                }
                if let Some(status) = self.library.status.visible(ui.ctx()) {
                    ui.label(status);
                }
                if let Some(message) = self.message.visible(ui.ctx()) {
                    ui.label(message);
                }
            },
        );
    }

    pub(super) fn apply_saved_plan(
        &mut self,
        mut incoming: Plan,
        replace: bool,
    ) -> Result<(), String> {
        validate(&incoming)?;
        // Merge limit first, before remapping
        // IDs or touching the current plan (base names included):
        // a rejected merge must leave the plan exactly as it was.
        if !replace
            && component_count(&self.plan) + component_count(&incoming) > MAX_PLAN_COMPONENTS
        {
            return Err("Merging this plan would exceed the component limit.".into());
        }
        normalize_partitions(&mut incoming);
        if replace {
            self.plan = incoming;
        } else {
            let mut remap = BTreeMap::new();
            let mut next = self.next_id.max(
                self.plan
                    .placements
                    .iter()
                    .map(|p| p.id.max(p.base_id))
                    .chain(
                        self.plan
                            .attachments
                            .iter()
                            .chain(&self.plan.disabled_partitions)
                            .map(|a| a.id),
                    )
                    .chain(
                        self.plan
                            .free_placements
                            .iter()
                            .map(|item| item.id.max(item.base_id)),
                    )
                    .max()
                    .unwrap_or(0)
                    .saturating_add(1),
            );
            for id in incoming
                .placements
                .iter()
                .map(|p| p.id)
                .chain(
                    incoming
                        .attachments
                        .iter()
                        .chain(&incoming.disabled_partitions)
                        .map(|a| a.id),
                )
                .chain(incoming.placements.iter().map(|p| p.base_id))
                .chain(
                    incoming
                        .free_placements
                        .iter()
                        .flat_map(|item| [item.id, item.base_id]),
                )
                .filter(|id| *id != 0)
            {
                if let std::collections::btree_map::Entry::Vacant(entry) = remap.entry(id) {
                    entry.insert(next);
                    next = next
                        .checked_add(1)
                        .ok_or("Plan contains too many components.")?;
                }
            }
            // Place beside the current footprint, on the same five-metre grid.
            let offset = if (self.plan.placements.is_empty()
                && self.plan.free_placements.is_empty())
                || (incoming.placements.is_empty() && incoming.free_placements.is_empty())
            {
                0.
            } else {
                let right = self
                    .plan
                    .placements
                    .iter()
                    .map(|p| (p.tech.as_str(), p.position[0]))
                    .chain(
                        self.plan
                            .free_placements
                            .iter()
                            .map(|p| (p.tech.as_str(), p.position[0])),
                    )
                    .map(|(tech, x)| {
                        let extra = rules::find_piece(&self.data.pieces, tech)
                            .map(|piece| piece.bounds[3].abs().max(piece.bounds[5].abs()))
                            .unwrap_or(30.);
                        x + extra
                    })
                    .fold(f32::NEG_INFINITY, f32::max);
                let left = incoming
                    .placements
                    .iter()
                    .map(|p| p.position[0])
                    .chain(incoming.free_placements.iter().map(|p| p.position[0]))
                    .fold(f32::INFINITY, f32::min);
                ((right + 20. - left) / rules::CELL_SIZE[0]).ceil() * rules::CELL_SIZE[0]
            };
            for p in &mut incoming.placements {
                p.id = remap[&p.id];
                p.base_id = if p.base_id == 0 { 0 } else { remap[&p.base_id] };
                p.position[0] += offset;
                if rules::find_piece(&self.data.pieces, &p.tech)
                    .is_some_and(|p| crate::base_planner_energy::is_charger(p.key()))
                {
                    p.charging = true;
                }
            }
            for a in incoming
                .attachments
                .iter_mut()
                .chain(&mut incoming.disabled_partitions)
            {
                a.id = remap[&a.id];
                a.parent_id = remap[&a.parent_id];
                if crate::base_planner_energy::is_charger(&a.tech) {
                    a.charging = true;
                }
            }
            for item in &mut incoming.free_placements {
                item.id = remap[&item.id];
                item.base_id = if item.base_id == 0 {
                    0
                } else {
                    remap[&item.base_id]
                };
                item.position[0] += offset;
                if crate::base_planner_energy::is_charger(&item.tech) {
                    item.charging = true;
                }
            }
            for (id, name) in incoming.base_names {
                if let Some(&new) = remap.get(&id) {
                    self.plan.base_names.insert(new, name);
                }
            }
            self.plan.placements.extend(incoming.placements);
            self.plan.attachments.extend(incoming.attachments);
            self.plan.free_placements.extend(incoming.free_placements);
            self.plan
                .disabled_partitions
                .extend(incoming.disabled_partitions);
        }
        self.next_id = self.next_id.max(
            self.plan
                .placements
                .iter()
                .map(|p| p.id.max(p.base_id))
                .chain(
                    self.plan
                        .attachments
                        .iter()
                        .chain(&self.plan.disabled_partitions)
                        .map(|a| a.id),
                )
                .chain(
                    self.plan
                        .free_placements
                        .iter()
                        .map(|item| item.id.max(item.base_id)),
                )
                .chain(self.plan.base_names.keys().copied())
                .max()
                .unwrap_or(0)
                .saturating_add(1),
        );
        self.floorplan_state = Default::default();
        self.selected = None;
        self.selected_ids.clear();
        self.selected_piece = None;
        self.renaming_base = None;
        self.inspect = true;
        self.dirty = true;
        self.view
            .frame_plan(self.plan.placements.iter().map(|p| p.position));
        self.library.refresh();
        Ok(())
    }

    pub(super) fn saved_plan_windows(&mut self, ctx: &egui::Context) {
        if let Some((path, mut name)) = self.library.rename.take() {
            let mut open = true;
            let mut apply = false;
            let mut cancel = false;
            crate::ui_polish::dialog_window(
                ctx,
                "Rename Base Plan",
                Some(&mut open),
                crate::ui_polish::DialogOptions::default(),
                |ui| {
                    ui.add(egui::TextEdit::singleline(&mut name).char_limit(100));
                    crate::ui_polish::button_group(ui, |ui| {
                        cancel = ui.button("Cancel").clicked();
                        let rename =
                            ui.add_enabled(!name.trim().is_empty(), egui::Button::new("Rename"));
                        if name.trim().is_empty() {
                            rename.disabled_hover_text_once("Enter a name first.");
                        } else {
                            apply = rename.clicked();
                        }
                    });
                },
            );
            if apply {
                match self.library.rename_file(&path, &name) {
                    Ok(()) => self.library.status.set("Renamed plan."),
                    Err(error) => {
                        self.library.status.set(error);
                        self.library.rename = Some((path, name));
                    }
                }
            } else if open && !cancel {
                self.library.rename = Some((path, name));
            }
        }
        if let Some(path) = self.library.delete.take() {
            let mut open = true;
            let mut remove = false;
            let mut cancel = false;
            crate::ui_polish::dialog_window(
                ctx,
                "Delete base plan?",
                Some(&mut open),
                crate::ui_polish::DialogOptions::default(),
                |ui| {
                    ui.label(format!(
                        "Delete {}?",
                        path.file_stem().unwrap_or_default().to_string_lossy()
                    ));
                    crate::ui_polish::button_group(ui, |ui| {
                        cancel = ui.button("Cancel").clicked();
                        remove = ui.add(crate::ui_polish::danger_button("Delete")).clicked();
                    });
                },
            );
            if remove {
                match std::fs::remove_file(&path) {
                    Ok(()) => {
                        self.library.load = None;
                        self.library.status.set("Deleted plan.");
                        self.library.refresh();
                    }
                    Err(error) => self
                        .library
                        .status
                        .set(format!("Cannot delete plan: {error}")),
                }
            } else if open && !cancel {
                self.library.delete = Some(path);
            }
        }

        if let Some(mut draft) = self.library.save.take() {
            let mut open = true;
            let mut save = false;
            let mut cancel = false;
            crate::ui_polish::dialog_window(
                ctx,
                "Save Base Plan",
                Some(&mut open),
                crate::ui_polish::DialogOptions::default(),
                |ui| {
                    ui.label(format!(
                        "{} components",
                        draft.plan.placements.len()
                            + draft.plan.attachments.len()
                            + draft.plan.free_placements.len()
                    ));
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.name)
                            .hint_text("Name")
                            .char_limit(100),
                    );
                    crate::ui_polish::button_group(ui, |ui| {
                        cancel = ui.button("Cancel").clicked();
                        let save_button = ui
                            .add_enabled(!draft.name.trim().is_empty(), egui::Button::new("Save"));
                        if draft.name.trim().is_empty() {
                            save_button.disabled_hover_text_once("Enter a name first.");
                        } else {
                            save = save_button.clicked();
                        }
                    });
                },
            );
            if save {
                match self.library.write_save(&draft.name, &draft.plan) {
                    Ok(path) => {
                        self.library.status.set(format!(
                            "Saved {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        self.library.refresh();
                    }
                    Err(error) => {
                        self.library.status.set(error);
                        self.library.save = Some(draft);
                    }
                }
            } else if open && !cancel {
                self.library.save = Some(draft);
            }
        }
        if let Some(mut draft) = self.library.load.take() {
            let mut open = true;
            let mut action = None;
            let mut export = false;
            let mut cancel = false;
            crate::ui_polish::dialog_window(
                ctx,
                "Load Base Plan",
                Some(&mut open),
                crate::ui_polish::DialogOptions::default(),
                |ui| {
                    ui.strong(&draft.name);
                    let groups = groups(&draft.plan, &self.data.pieces);
                    let selected = draft
                        .base
                        .and_then(|b| draft.plan.base_names.get(&b).cloned())
                        .unwrap_or_else(|| "Whole Plan".into());
                    crate::ui_polish::combo_box(ui, "saved-base-selection", selected, |ui| {
                        ui.selectable_value(&mut draft.base, None, "Whole Plan");
                        for (index, (id, _)) in groups.iter().enumerate() {
                            let name = draft
                                .plan
                                .base_names
                                .get(id)
                                .cloned()
                                .unwrap_or_else(|| format!("Base {}", index + 1));
                            ui.selectable_value(&mut draft.base, Some(*id), name);
                        }
                    });
                    if draft.confirm_replace {
                        ui.colored_label(
                            crate::ui_polish::RED(),
                            "Replace the current plan? Unsaved changes to it are discarded. You can undo with Ctrl/Cmd+Z.",
                        );
                        crate::ui_polish::button_group(ui, |ui| {
                            if ui.button("Cancel").clicked() {
                                draft.confirm_replace = false;
                            }
                            if ui
                                .add(crate::ui_polish::danger_button("Replace Current Plan"))
                                .clicked()
                            {
                                action = Some(true);
                            }
                        });
                    } else {
                        crate::ui_polish::button_group(ui, |ui| {
                            cancel = ui.button("Cancel").clicked();
                            if ui
                                .button("Add to Plan")
                                .hover_text_once("Places the loaded bases beside the current plan.")
                                .clicked()
                            {
                                action = Some(false);
                            }
                            if ui.button("Export 3D").clicked() {
                                export = true;
                            }
                            if ui
                                .add(crate::ui_polish::danger_button("Replace Plan\u{2026}"))
                                .hover_text_once("Discards unsaved changes to the current plan.")
                                .clicked()
                            {
                                draft.confirm_replace = true;
                            }
                        });
                    }
                },
            );
            if export {
                let groups = groups(&draft.plan, &self.data.pieces);
                let members = draft.base.and_then(|id| {
                    groups
                        .iter()
                        .find(|(b, _)| *b == id)
                        .map(|(_, ids)| ids.as_slice())
                });
                let incoming = subset(&draft.plan, members, &self.data.pieces);
                let name = draft
                    .base
                    .and_then(|id| draft.plan.base_names.get(&id).cloned())
                    .unwrap_or_else(|| draft.name.clone());
                self.begin_model_export(ctx, name, &incoming);
            } else if let Some(replace) = action {
                let groups = groups(&draft.plan, &self.data.pieces);
                let members = draft.base.and_then(|id| {
                    groups
                        .iter()
                        .find(|(b, _)| *b == id)
                        .map(|(_, ids)| ids.as_slice())
                });
                let incoming = subset(&draft.plan, members, &self.data.pieces);
                match self.apply_saved_plan(incoming, replace) {
                    Ok(()) => self.library.status.set(if replace {
                        "Loaded plan."
                    } else {
                        "Added saved bases to the plan."
                    }),
                    Err(error) => {
                        self.library.status.set(error);
                        self.library.load = Some(draft);
                    }
                }
            } else if open && !cancel {
                self.library.load = Some(draft);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::{Attachment, FreePlacement, Placement};

    fn placement(id: u64, base_id: u64) -> Placement {
        Placement {
            id,
            base_id,
            tech: "BaseRoom".into(),
            ..Default::default()
        }
    }

    fn plan_with(placements: Vec<Placement>) -> Plan {
        Plan {
            placements: placements.into(),
            ..Default::default()
        }
    }

    fn write_temp(name: &str, contents: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("atlas-saves-tests-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}.json"));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn legacy_bare_plan_reads_with_file_stem_name() {
        let path = write_temp(
            "legacy-base",
            r#"{"placements":[{"id":1,"tech":"BaseRoom"}],"depth":42}"#,
        );
        let (name, plan) = Library::read_plan(&path).unwrap();
        assert_eq!(name, "legacy-base");
        assert_eq!(plan.placements.len(), 1);
        assert_eq!(plan.depth, 42.0);
        // Legacy files predate daylight; they were made at full daylight.
        assert_eq!(plan.daylight, 1.0);
        assert!(plan.free_placements.is_empty());
    }

    fn free(id: u64, base_id: u64) -> FreePlacement {
        FreePlacement {
            id,
            base_id,
            tech: "Fabricator".into(),
            position: [1.0, 2.0, 3.0],
            rotation: [
                0.0,
                std::f32::consts::FRAC_1_SQRT_2,
                0.0,
                std::f32::consts::FRAC_1_SQRT_2,
            ],
            charging: true,
            temperature: 20.0,
        }
    }

    #[test]
    fn free_placements_round_trip_and_validate() {
        let mut plan = plan_with(vec![placement(1, 10)]);
        plan.free_placements = vec![free(2, 10)].into();
        let value = serde_json::to_value(&plan).unwrap();
        assert!(
            (value["free_placements"][0]["rotation"][1].as_f64().unwrap()
                - std::f64::consts::FRAC_1_SQRT_2)
                .abs()
                < 0.000001
        );
        let decoded: Plan = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.free_placements[0], free(2, 10));
        assert!(validate(&decoded).is_ok());
        assert_eq!(component_count(&decoded), 2);

        let mut invalid = decoded.clone();
        invalid.free_placements[0].id = 1;
        assert!(validate(&invalid).is_err());
        let mut invalid = decoded.clone();
        invalid.free_placements[0].rotation = [0.0; 4];
        assert!(validate(&invalid).is_err());
        let mut invalid = decoded.clone();
        invalid.free_placements[0].position[0] = f32::NAN;
        assert!(validate(&invalid).is_err());
        let mut invalid = decoded;
        invalid.free_placements = (0..MAX_PLAN_COMPONENTS)
            .map(|index| free(index as u64 + 100, 10))
            .collect::<Vec<_>>()
            .into();
        assert!(validate(&invalid).is_err());
    }

    #[test]
    fn future_saved_plan_version_is_rejected_with_update_message() {
        let path = write_temp(
            "future",
            r#"{"format":"atlas-base-plan","version":2,"name":"Future","plan":{"placements":[]}}"#,
        );
        let error = Library::read_plan(&path).err().unwrap();
        assert!(error.contains("format version 2"), "{error}");
        assert!(error.contains("Update Atlas"), "{error}");
    }

    #[test]
    fn unsupported_and_non_plan_files_are_rejected() {
        for (name, contents, expected) in [
            (
                "wrong-format",
                r#"{"format":"other","version":1,"name":"X","plan":{"placements":[]}}"#,
                "Unsupported base plan format.",
            ),
            (
                "version-zero",
                r#"{"format":"atlas-base-plan","version":0,"name":"X","plan":{"placements":[]}}"#,
                "Unsupported base plan format.",
            ),
            (
                "not-a-plan",
                r#"{"hello":true}"#,
                "This file is not a base plan.",
            ),
        ] {
            let path = write_temp(name, contents);
            assert_eq!(Library::read_plan(&path).err().unwrap(), expected);
        }
    }

    #[test]
    fn validate_rejects_crafted_component_counts() {
        let placements = (1..=MAX_PLAN_COMPONENTS as u64 + 1)
            .map(|id| placement(id, 10))
            .collect();
        assert!(validate(&plan_with(placements)).is_err());
    }

    #[test]
    fn validate_rejects_duplicates_and_dangling_attachments() {
        assert!(validate(&plan_with(vec![placement(1, 10), placement(2, 10)])).is_ok());
        // Duplicate placement id.
        assert!(validate(&plan_with(vec![placement(1, 10), placement(1, 10)])).is_err());
        // Zero id and empty tech.
        assert!(validate(&plan_with(vec![placement(0, 10)])).is_err());
        let mut empty_tech = placement(1, 10);
        empty_tech.tech.clear();
        assert!(validate(&plan_with(vec![empty_tech])).is_err());
        // Attachment reusing a placement id, and one with a missing parent.
        let mut plan = plan_with(vec![placement(1, 10)]);
        plan.attachments = vec![Attachment {
            id: 1,
            parent_id: 1,
            tech: "Locker".into(),
            ..Default::default()
        }]
        .into();
        assert!(validate(&plan).is_err());
        plan.attachments = vec![Attachment {
            id: 2,
            parent_id: 99,
            tech: "Locker".into(),
            ..Default::default()
        }]
        .into();
        assert!(validate(&plan).is_err());
        // Out-of-range daylight.
        let mut plan = plan_with(vec![placement(1, 10)]);
        plan.daylight = 1.5;
        assert!(validate(&plan).is_err());
    }

    #[test]
    fn rejected_merge_counts_disabled_partitions_and_mutates_nothing() {
        let root = std::env::temp_dir().join(format!(
            "atlas-merge-limit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut planner = Planner::new(root.join("data"), root.join("state"));
        // Disabled partitions count toward the limit.
        planner.plan.disabled_partitions = (0..MAX_PLAN_COMPONENTS - 1)
            .map(|index| Attachment {
                id: index as u64 + 100,
                parent_id: 1,
                tech: "BasePartition".into(),
                ..Default::default()
            })
            .collect::<Vec<_>>()
            .into();
        planner.plan.base_names = BTreeMap::from([(1, "Keep".to_owned())]).into();
        let mut incoming = plan_with(vec![placement(1, 1), placement(2, 1)]);
        incoming.base_names = BTreeMap::from([(1, "Incoming".to_owned())]).into();
        assert!(planner.apply_saved_plan(incoming, false).is_err());
        assert!(
            planner.plan.placements.is_empty(),
            "merge mutated placements"
        );
        assert_eq!(
            planner.plan.base_names.get(&1).map(String::as_str),
            Some("Keep"),
            "rejected merge must not insert incoming base names"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn merge_remaps_and_offsets_free_placements() {
        let root = seed_dir("merge-free");
        let mut planner = Planner::new(root.join("data"), root.join("state"));
        planner.plan = plan_with(vec![placement(1, 10)]);
        planner.next_id = 100;
        let mut incoming = plan_with(vec![placement(1, 10)]);
        incoming.free_placements = vec![free(2, 10)].into();
        planner.apply_saved_plan(incoming, false).unwrap();
        assert_eq!(planner.plan.free_placements.len(), 1);
        let item = &planner.plan.free_placements[0];
        assert!(item.id >= 100);
        assert!(item.base_id >= 100);
        assert!(item.position[0] > 1.0);
        assert_eq!(item.rotation, free(2, 10).rotation);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn groups_use_base_id_and_legacy_zero_stays_separate() {
        let pieces: &[rules::Piece] = &[];
        // Legacy plan: every base_id is 0, so nothing is merged by
        // membership and each piece keys its own group.
        let legacy = plan_with(vec![placement(1, 0), placement(2, 0)]);
        assert_eq!(groups(&legacy, pieces), vec![(1, vec![1]), (2, vec![2])]);
        // Shared base_id groups together under that id; a different base
        // and a legacy piece stay apart.
        let plan = plan_with(vec![
            placement(1, 10),
            placement(2, 10),
            placement(3, 20),
            placement(4, 0),
        ]);
        assert_eq!(
            groups(&plan, pieces),
            vec![(10, vec![1, 2]), (20, vec![3]), (4, vec![4])]
        );
    }

    #[test]
    fn exterior_generators_join_nearest_base_not_their_own_group() {
        let room = rules::Piece {
            tech: "BaseRoom".into(),
            kind: "base_cell".into(),
            cell_type: "Room".into(),
            grid_cells: vec![[0, 0, 0]],
            ..Default::default()
        };
        let solar = rules::Piece {
            tech: "SolarPanel".into(),
            kind: "exterior".into(),
            ..Default::default()
        };
        let pieces = vec![room, solar];
        let mut near_room = placement(1, 10);
        near_room.position = [0.0; 3];
        let mut far_room = placement(2, 20);
        far_room.position = [100.0, 0.0, 0.0];
        // Placed before any base existed, so its base_id is its own
        // id; grouping must still attach it to the nearest base.
        let mut panel = placement(3, 3);
        panel.tech = "SolarPanel".into();
        panel.position = [8.0, 0.0, 0.0];
        let plan = plan_with(vec![near_room.clone(), far_room.clone(), panel.clone()]);
        assert_eq!(
            groups(&plan, &pieces),
            vec![(10, vec![1, 3]), (20, vec![2])]
        );
        // An explicit base membership wins over proximity.
        panel.base_id = 20;
        let plan = plan_with(vec![near_room, far_room, panel]);
        assert_eq!(
            groups(&plan, &pieces),
            vec![(10, vec![1]), (20, vec![2, 3])]
        );
    }

    #[test]
    fn subset_keeps_names_attachments_and_clears_gathered() {
        let pieces: &[rules::Piece] = &[];
        let mut plan = plan_with(vec![placement(1, 10), placement(2, 10), placement(3, 20)]);
        plan.attachments = vec![
            Attachment {
                id: 4,
                parent_id: 1,
                tech: "Locker".into(),
                ..Default::default()
            },
            Attachment {
                id: 5,
                parent_id: 3,
                tech: "Locker".into(),
                ..Default::default()
            },
        ]
        .into();
        plan.free_placements = vec![free(6, 10), free(7, 20)].into();
        plan.base_names = BTreeMap::from([(10, "Home".to_owned())]).into();
        plan.gathered = BTreeSet::from(["Titanium".to_owned()]).into();

        let copy = subset(&plan, Some(&[1, 2]), pieces);
        assert_eq!(copy.placements.len(), 2);
        assert_eq!(
            copy.attachments.iter().map(|a| a.id).collect::<Vec<_>>(),
            vec![4]
        );
        assert_eq!(copy.base_names.get(&10).map(String::as_str), Some("Home"));
        assert_eq!(
            copy.free_placements
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            vec![6]
        );
        assert_eq!(copy.free_placements[0].base_id, 10);
        assert!(copy.gathered.is_empty());

        // Unnamed bases get a generated name in a whole-plan snapshot.
        let whole = subset(&plan, None, pieces);
        assert_eq!(whole.base_names.get(&10).map(String::as_str), Some("Home"));
        assert_eq!(
            whole.base_names.get(&20).map(String::as_str),
            Some("Base 2")
        );
        assert_eq!(whole.free_placements.len(), 2);
    }

    fn attachment(id: u64, tech: &str) -> Attachment {
        Attachment {
            id,
            parent_id: 1,
            tech: tech.into(),
            wall_slot: None,
            charging: false,
            temperature: 75.,
            ..Default::default()
        }
    }

    #[test]
    fn suspended_partitions_fold_back_into_attachments() {
        let mut plan = Plan {
            attachments: vec![
                attachment(2, "BasePartition"),
                attachment(3, "BasePartitionDoor"),
                attachment(4, "Fabricator"),
            ]
            .into(),
            disabled_partitions: vec![attachment(5, "BasePartition")].into(),
            ..Default::default()
        };
        normalize_partitions(&mut plan);
        assert_eq!(plan.attachments.len(), 4);
        assert!(plan.disabled_partitions.is_empty());
        assert_eq!(
            plan.attachments
                .iter()
                .filter(|a| is_partition(&a.tech))
                .count(),
            3
        );
    }

    fn seed_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "atlas-seed-tests-{}-{name}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn example_plans_seed_once_without_overwriting_user_plans() {
        // Fresh library: both examples seed, then deletions stick.
        let dir = seed_dir("fresh");
        seed_example_plans(&dir, true).unwrap();
        for example in EXAMPLE_PLANS {
            assert!(dir.join(example.file_name).is_file(), "{}", example.id);
            assert!(
                dir.join(format!(".example-{}-initialized", example.id))
                    .is_file(),
                "{}",
                example.id
            );
        }
        let (name, _) = Library::read_plan(&dir.join("Floor Plan Test.json")).unwrap();
        assert_eq!(name, "Floor Plan Test");
        std::fs::remove_file(dir.join("Floor Plan Test.json")).unwrap();
        seed_example_plans(&dir, true).unwrap();
        assert!(
            !dir.join("Floor Plan Test.json").exists(),
            "deleted Floor Plan Test must not be seeded again"
        );
        std::fs::remove_file(dir.join("Performance Benchmark - 972 components.json")).unwrap();
        seed_example_plans(&dir, true).unwrap();
        assert!(
            !dir.join("Performance Benchmark - 972 components.json")
                .exists(),
            "deleted example must not be seeded again"
        );
        assert!(!dir.join("Floor Plan Test.json").exists());
        std::fs::remove_dir_all(&dir).unwrap();

        // A user's existing Floor Plan Test copy is left untouched, and
        // removing it afterwards does not resurrect a seeded copy.
        let dir = seed_dir("user-plan");
        std::fs::write(dir.join("Floor Plan Test.json"), b"user plan").unwrap();
        seed_example_plans(&dir, true).unwrap();
        assert_eq!(
            std::fs::read(dir.join("Floor Plan Test.json")).unwrap(),
            b"user plan"
        );
        assert!(
            dir.join("Performance Benchmark - 972 components.json")
                .is_file()
        );
        std::fs::remove_file(dir.join("Floor Plan Test.json")).unwrap();
        seed_example_plans(&dir, true).unwrap();
        assert!(!dir.join("Floor Plan Test.json").exists());
        std::fs::remove_dir_all(&dir).unwrap();

        // Examples disabled for this game: nothing seeds, and the
        // markers record that first use exactly as before.
        let dir = seed_dir("disabled");
        seed_example_plans(&dir, false).unwrap();
        for example in EXAMPLE_PLANS {
            assert!(!dir.join(example.file_name).exists(), "{}", example.id);
        }
        seed_example_plans(&dir, true).unwrap();
        for example in EXAMPLE_PLANS {
            assert!(!dir.join(example.file_name).exists(), "{}", example.id);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn floor_plan_test_loads_and_every_piece_and_attachment_is_legal() {
        let dir = seed_dir("floor-plan-test");
        std::fs::write(
            dir.join("Floor Plan Test.json"),
            include_str!("../tests/fixtures/base-plan-floor-plan-test.json"),
        )
        .unwrap();
        let (name, plan) = Library::read_plan(&dir.join("Floor Plan Test.json")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(name, "Floor Plan Test");
        assert_eq!(plan.placements.len(), 70);
        assert_eq!(plan.attachments.len(), 138);
        assert!(plan.disabled_partitions.is_empty());
        assert_eq!(
            plan.base_names.get(&1).map(String::as_str),
            Some(name.as_str())
        );
        assert!(plan.placements.iter().all(|piece| piece.base_id == 1));

        let placement_techs: BTreeSet<&str> = plan
            .placements
            .iter()
            .map(|piece| piece.tech.as_str())
            .collect();
        assert_eq!(
            placement_techs,
            BTreeSet::from([
                "BaseConnector",
                "BaseCorridorGlassI",
                "BaseCorridorGlassL",
                "BaseCorridorI",
                "BaseCorridorL",
                "BaseCorridorT",
                "BaseCorridorX",
                "BaseFoundation",
                "BaseLargeRoom",
                "BaseMapRoom",
                "BaseMoonpool",
                "BaseObservatory",
                "BaseRoom",
                "SolarPanel",
                "ThermalPlant",
            ])
        );
        let attachment_techs: BTreeSet<&str> = plan
            .attachments
            .iter()
            .map(|item| item.tech.as_str())
            .collect();
        assert_eq!(
            attachment_techs,
            BTreeSet::from([
                "BaseBioReactor",
                "BaseBulkhead",
                "BaseFiltrationMachine",
                "BaseGlassDome",
                "BaseHatch",
                "BaseLadder",
                "BaseLargeGlassDome",
                "BaseNuclearReactor",
                "BasePlanter",
                "BaseReinforcement",
                "BaseUpgradeConsole",
                "BaseWaterPark",
                "BaseWindow",
            ])
        );
        // Foundation level through the top corridor level.
        let levels: BTreeSet<i32> = plan
            .placements
            .iter()
            .map(|piece| (piece.position[1] / rules::CELL_SIZE[1]).round() as i32)
            .collect();
        assert_eq!(levels, BTreeSet::from([-1, 0, 1, 2, 3, 4]));

        // Every placement builds in plan order and every attachment
        // is legal against the finished plan, under the extractor's
        // authored geometry (synthetic catalogue, no game data).
        let pieces = rules::floor_plan_test_catalogue();
        let mut placed: Vec<Placement> = Vec::new();
        for placement in &plan.placements {
            let piece = rules::find_piece(&pieces, &placement.tech)
                .unwrap_or_else(|| panic!("unknown placement tech {}", placement.tech));
            assert!(
                placement.yaw < rules::rotation_count(piece),
                "{} yaw {}",
                placement.tech,
                placement.yaw
            );
            rules::validate(
                piece,
                &pieces,
                &placed,
                &rules::Candidate {
                    position: placement.position,
                    yaw: placement.yaw,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|error| {
                panic!(
                    "placement {} {} at {:?}: {error}",
                    placement.id, placement.tech, placement.position
                )
            });
            placed.push(placement.clone());
        }
        let mut attached: Vec<Attachment> = Vec::new();
        for item in &plan.attachments {
            let piece = rules::find_piece(&pieces, &item.tech)
                .unwrap_or_else(|| panic!("unknown attachment tech {}", item.tech));
            rules::interior_allowed(
                &pieces,
                &plan.placements,
                &attached,
                item.parent_id,
                piece,
                item.wall_slot,
            )
            .unwrap_or_else(|error| {
                panic!(
                    "attachment {} {} on {} slot {:?}: {error}",
                    item.id, item.tech, item.parent_id, item.wall_slot
                )
            });
            attached.push(item.clone());
        }

        // Socket joins: 63 horizontal plus 9 vertical. Only the
        // foundations and the three stacked rooms (joined by ladders,
        // not sockets) have no socket join.
        let mut joins = 0;
        let mut vertical = 0;
        let mut joined: BTreeSet<u64> = BTreeSet::new();
        for (index, a) in plan.placements.iter().enumerate() {
            let Some(piece_a) = rules::find_piece(&pieces, &a.tech) else {
                continue;
            };
            for b in &plan.placements[index + 1..] {
                let Some(piece_b) = rules::find_piece(&pieces, &b.tech) else {
                    continue;
                };
                for socket_a in &piece_a.connectors {
                    for socket_b in &piece_b.connectors {
                        let normal_a =
                            rules::rotate(socket_a.normal.map(|value| value as f32), a.yaw);
                        let normal_b =
                            rules::rotate(socket_b.normal.map(|value| value as f32), b.yaw);
                        let position_a = rules::world(socket_a.position, a);
                        let position_b = rules::world(socket_b.position, b);
                        if (0..3).all(|axis| (normal_a[axis] + normal_b[axis]).abs() < 0.01)
                            && (0..3).all(|axis| (position_a[axis] - position_b[axis]).abs() < 0.06)
                        {
                            joins += 1;
                            vertical += usize::from(normal_a[1].abs() > 0.5);
                            joined.insert(a.id);
                            joined.insert(b.id);
                        }
                    }
                }
            }
        }
        assert_eq!((joins, vertical), (72, 9));
        let unjoined: Vec<(&str, [f32; 3])> = plan
            .placements
            .iter()
            .filter(|piece| !joined.contains(&piece.id))
            .map(|piece| (piece.tech.as_str(), piece.position))
            .collect();
        assert_eq!(
            unjoined,
            vec![
                ("BaseFoundation", [0.0, -3.5, 0.0]),
                ("BaseFoundation", [10.0, -3.5, 0.0]),
                ("BaseRoom", [0.0, 3.5, 0.0]),
                ("BaseLargeRoom", [45.0, 3.5, 5.0]),
                ("BaseLargeRoom", [45.0, 3.5, 50.0]),
                ("SolarPanel", [2.5, 3.5, -7.5]),
                ("ThermalPlant", [12.5, 0.0, -7.5]),
            ]
        );

        // Owner variants: every wall/console fitting appears on each
        // owner the catalogue permits, short ends included, and the
        // multipurpose room's diagonal walls carry accessories.
        let parent = |id: u64| plan.placements.iter().find(|piece| piece.id == id).unwrap();
        let mut variants: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for item in &plan.attachments {
            let owner_placement = parent(item.parent_id);
            let owner = rules::find_piece(&pieces, &owner_placement.tech).unwrap();
            let piece = rules::find_piece(&pieces, &item.tech).unwrap();
            let variant = if matches!(piece.occupancy.as_str(), "wall" | "console") {
                let wall = &owner.walls[item.wall_slot.unwrap()];
                if wall.normal[0] != 0
                    && matches!(owner.cell_type.as_str(), "Moonpool" | "LargeRoom")
                {
                    format!("{}Short", owner.cell_type)
                } else {
                    owner.cell_type.clone()
                }
            } else {
                owner.cell_type.clone()
            };
            variants
                .entry(item.tech.as_str())
                .or_default()
                .insert(variant);
        }
        let expected: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::from([
            ("BaseBioReactor", BTreeSet::from(["LargeRoom", "Room"])),
            (
                "BaseBulkhead",
                BTreeSet::from(["Corridor", "LargeRoom", "Moonpool", "Room"]),
            ),
            (
                "BaseFiltrationMachine",
                BTreeSet::from(["LargeRoom", "LargeRoomShort", "Room"]),
            ),
            ("BaseGlassDome", BTreeSet::from(["Room"])),
            (
                "BaseHatch",
                BTreeSet::from([
                    "Corridor",
                    "LargeRoom",
                    "LargeRoomShort",
                    "MapRoom",
                    "Moonpool",
                    "MoonpoolShort",
                    "Observatory",
                    "Room",
                ]),
            ),
            (
                "BaseLadder",
                BTreeSet::from(["Corridor", "LargeRoom", "Room"]),
            ),
            ("BaseLargeGlassDome", BTreeSet::from(["LargeRoom"])),
            ("BaseNuclearReactor", BTreeSet::from(["LargeRoom", "Room"])),
            (
                "BasePlanter",
                BTreeSet::from([
                    "Corridor",
                    "LargeRoom",
                    "LargeRoomShort",
                    "Moonpool",
                    "MoonpoolShort",
                    "Room",
                ]),
            ),
            (
                "BaseReinforcement",
                BTreeSet::from([
                    "Corridor",
                    "LargeRoom",
                    "LargeRoomShort",
                    "Moonpool",
                    "MoonpoolShort",
                    "Room",
                ]),
            ),
            (
                "BaseUpgradeConsole",
                BTreeSet::from(["Moonpool", "MoonpoolShort"]),
            ),
            ("BaseWaterPark", BTreeSet::from(["LargeRoom", "Room"])),
            (
                "BaseWindow",
                BTreeSet::from([
                    "Corridor",
                    "LargeRoom",
                    "LargeRoomShort",
                    "MapRoom",
                    "Moonpool",
                    "MoonpoolShort",
                    "Room",
                ]),
            ),
        ]);
        for (tech, owners) in expected {
            let actual: BTreeSet<&str> = variants[tech].iter().map(String::as_str).collect();
            assert_eq!(actual, owners, "{tech} owner variants");
        }
        for tech in [
            "BaseHatch",
            "BaseWindow",
            "BaseReinforcement",
            "BasePlanter",
        ] {
            assert!(
                plan.attachments.iter().any(|item| {
                    item.tech == tech
                        && parent(item.parent_id).tech == "BaseRoom"
                        && item.wall_slot.is_some_and(|slot| slot % 2 == 1)
                }),
                "{tech} on a diagonal multipurpose-room wall"
            );
        }
    }

    #[test]
    fn floor_plan_test_fixture_is_legal_in_final_state() {
        // Plan-order legality alone cannot see a hatch sealed by a
        // later cell, a dome stacked over, a wall accessory claimed
        // by a later connection, or an attachment that only conflicts
        // with one listed after it. Revalidate every placement and
        // attachment against the finished plan, under the synthetic
        // catalogue's game cell sizes, wall slots and face types.
        let document: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/base-plan-floor-plan-test.json"
        ))
        .unwrap();
        let placements: Vec<Placement> =
            serde_json::from_value(document["plan"]["placements"].clone()).unwrap();
        let attachments: Vec<Attachment> =
            serde_json::from_value(document["plan"]["attachments"].clone()).unwrap();
        assert_eq!((placements.len(), attachments.len()), (70, 138));
        let pieces = rules::floor_plan_test_catalogue();

        // Ladders span the vertical connection they serve and their
        // slot is a ladder-mask index, not a wall slot, so they are
        // validated by `interior_allowed` below rather than as a
        // fitting on the connecting face.
        let fittings: Vec<Attachment> = attachments
            .iter()
            .filter(|item| item.tech != "BaseLadder")
            .cloned()
            .collect();
        for placement in &placements {
            let piece = rules::find_piece(&pieces, &placement.tech)
                .unwrap_or_else(|| panic!("unknown placement tech {}", placement.tech));
            let others: Vec<Placement> = placements
                .iter()
                .filter(|other| other.id != placement.id)
                .cloned()
                .collect();
            rules::validate_with_attachments(
                piece,
                &pieces,
                &others,
                &fittings,
                &rules::Candidate {
                    position: placement.position,
                    yaw: placement.yaw,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|error| {
                panic!(
                    "placement {} {} at {:?} in final state: {error}",
                    placement.id, placement.tech, placement.position
                )
            });
        }
        for item in &attachments {
            let piece = rules::find_piece(&pieces, &item.tech)
                .unwrap_or_else(|| panic!("unknown attachment tech {}", item.tech));
            let others: Vec<Attachment> = attachments
                .iter()
                .filter(|other| other.id != item.id)
                .cloned()
                .collect();
            rules::interior_allowed(
                &pieces,
                &placements,
                &others,
                item.parent_id,
                piece,
                item.wall_slot,
            )
            .unwrap_or_else(|error| {
                panic!(
                    "attachment {} {} on {} slot {:?} in final state: {error}",
                    item.id, item.tech, item.parent_id, item.wall_slot
                )
            });
        }

        // One ladder is one face pair between stacked rooms: the
        // same shaft cell claimed from the room above and the room
        // below is a duplicate, which same-parent checks cannot see.
        // A mid-stack ladder may serve either neighbouring pair, so
        // assert an assignment of distinct shafts exists.
        let mut ladder_shafts: Vec<Vec<([i32; 2], i32)>> = Vec::new();
        for item in attachments.iter().filter(|item| item.tech == "BaseLadder") {
            let parent = placements
                .iter()
                .find(|placement| placement.id == item.parent_id)
                .unwrap();
            if !matches!(parent.tech.as_str(), "BaseRoom" | "BaseLargeRoom") {
                continue;
            }
            let owner = rules::find_piece(&pieces, &parent.tech).unwrap();
            let component = rules::find_piece(&pieces, &item.tech).unwrap();
            let cell = rules::component_cells(owner, component, item.wall_slot.unwrap_or(0))[0];
            let rotated = rules::rotate(cell.map(|value| value as f32), parent.yaw);
            let world = [
                (parent.position[0] / rules::CELL_SIZE[0]).round() as i32 + rotated[0] as i32,
                (parent.position[2] / rules::CELL_SIZE[2]).round() as i32 + rotated[2] as i32,
            ];
            let level = (parent.position[1] / rules::CELL_SIZE[1]).round() as i32;
            let stacked = |other_level: i32| {
                placements.iter().any(|other| {
                    other.tech == parent.tech
                        && other.position[0] == parent.position[0]
                        && other.position[2] == parent.position[2]
                        && (other.position[1] / rules::CELL_SIZE[1]).round() as i32 == other_level
                })
            };
            let mut options = Vec::new();
            if stacked(level - 1) {
                options.push((world, level - 1));
            }
            if stacked(level + 1) {
                options.push((world, level));
            }
            assert!(
                !options.is_empty(),
                "ladder {} reaches no stacked room",
                item.id
            );
            ladder_shafts.push(options);
        }
        fn assign_shafts(
            shafts: &[Vec<([i32; 2], i32)>],
            index: usize,
            used: &mut BTreeSet<([i32; 2], i32)>,
        ) -> bool {
            if index == shafts.len() {
                return true;
            }
            shafts[index].iter().any(|shaft| {
                used.insert(*shaft)
                    && (assign_shafts(shafts, index + 1, used) || {
                        used.remove(shaft);
                        false
                    })
            })
        }
        assert!(
            assign_shafts(&ladder_shafts, 0, &mut BTreeSet::new()),
            "duplicate ladder shaft between stacked rooms"
        );
    }
}
