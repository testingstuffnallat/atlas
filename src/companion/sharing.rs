use super::*;
use crate::ui_polish::HoverTextOnce as _;
use std::io::Read;
impl Dashboard {
    pub(super) fn begin_model_picker(&mut self, ctx: &egui::Context, name: String, plan: Value) {
        if self.picker.is_some() {
            // Never overwrite the snapshot waiting on the open
            // picker; that would export the wrong base to the
            // destination chosen for the first one.
            return;
        }
        self.picker_model = Some((name.clone(), plan));
        self.picker = Some(crate::dialogs::spawn(
            crate::dialogs::Kind::SaveModel(name),
            ctx.clone(),
        ));
    }
    pub(super) fn poll_picker(&mut self, action: &mut Option<Action>) {
        let result = crate::worker::poll(&mut self.picker)
            .map(|result| result.map_err(str::to_owned).and_then(|r| r));
        if let Some(result) = result {
            self.picker = None;
            match result {
                Ok(Some(path)) => {
                    if let Some((name, plan)) = self.picker_model.take() {
                        *action = Some(Action::ExportBaseModel {
                            name,
                            plan,
                            path: PathBuf::from(path),
                        });
                    } else {
                        self.share_path = path;
                        if !self.picker_save {
                            self.read_shared();
                        }
                    }
                }
                Ok(None) => {
                    self.picker_model = None;
                }
                Err(e) => {
                    self.picker_model = None;
                    self.status.set(e);
                }
            }
        }
    }
    pub(super) fn read_shared(&mut self) {
        let result = (|| {
            let p = Path::new(&self.share_path);
            let meta = std::fs::metadata(p).map_err(|e| e.to_string())?;
            if meta.len() > crate::companion_model::MAX_SHARE_BYTES as u64 {
                return Err("Plan exceeds the 16 MB limit.".into());
            }
            let mut bytes = Vec::new();
            std::fs::File::open(p)
                .map_err(|e| e.to_string())?
                .take(crate::companion_model::MAX_SHARE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            base_only(SharedPlan::decode(&bytes)?)
        })();
        match result {
            Ok(plan) => {
                self.shared = Some(plan);
                self.status.clear();
            }
            Err(e) => {
                self.shared = None;
                self.status.set(e)
            }
        }
    }
    pub(super) fn sharing_ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        root: &Path,
        input: Option<ShareInput>,
        action: &mut Option<Action>,
    ) {
        self.load_floorplan_catalog(root);
        crate::ui_polish::central_scroll(ui, "base-sharing-page", |ui| {
            let pieces = input
                .as_ref()
                .and_then(|i| i.base["placements"].as_array())
                .map(Vec::len)
                .unwrap_or(0);
            let attachments = input
                .as_ref()
                .and_then(|i| i.base["attachments"].as_array())
                .map(Vec::len)
                .unwrap_or(0);
            let free_placements = input
                .as_ref()
                .and_then(|i| i.base["free_placements"].as_array())
                .map(Vec::len)
                .unwrap_or(0);
            card(ui, |ui| {
                ui.strong("Share a Base Design");
                ui.add(
                    egui::TextEdit::singleline(&mut self.share_name)
                        .hint_text("Base Plan Name")
                        .desired_width(ui.available_width()),
                );
                metrics(
                    ui,
                    &[
                        ("Base Pieces", pieces.to_string()),
                        ("Attachments", attachments.to_string()),
                        ("Free-standing", free_placements.to_string()),
                    ],
                );
            });
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let reserved = crate::ui_polish::button_width(ui, "Choose export path…")
                        + crate::ui_polish::button_width(ui, "Choose plan file…")
                        + ui.spacing().item_spacing.x * 2.0;
                    crate::ui_polish::path_field(
                        ui,
                        &mut self.share_path,
                        reserved,
                        Some("Path to a .atlasplan File"),
                    );
                    let choose = ui.add_enabled(
                        self.picker.is_none(),
                        egui::Button::new("Choose export path…"),
                    );
                    if self.picker.is_some() {
                        choose
                            .clone()
                            .disabled_hover_text_once("A file picker is already open.");
                    }
                    if choose.clicked() {
                        self.picker_save = true;
                        self.picker = Some(crate::dialogs::spawn(
                            crate::dialogs::Kind::SavePlan,
                            ctx.clone(),
                        ));
                    }
                    let open = ui.add_enabled(
                        self.picker.is_none(),
                        egui::Button::new("Choose plan file…"),
                    );
                    if self.picker.is_some() {
                        open.clone()
                            .disabled_hover_text_once("A file picker is already open.");
                    }
                    if open.clicked() {
                        self.picker_save = false;
                        self.picker = Some(crate::dialogs::spawn(
                            crate::dialogs::Kind::OpenPlan,
                            ctx.clone(),
                        ));
                    }
                });
                if self.picker.is_some() {
                    ui.spinner();
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
                let current_base = input.as_ref().map(|i| &i.base);
                crate::ui_polish::button_group(ui, |ui| {
                    let export = ui.add_enabled(pieces > 0, egui::Button::new("Export Base Plan"));
                    if pieces == 0 {
                        export
                            .clone()
                            .disabled_hover_text_once("Add pieces to the base plan first.");
                    }
                    if export.clicked() {
                        let mut plan = SharedPlan::empty(self.share_name.trim().into());
                        plan.base = current_base.cloned();
                        self.status
                            .set(match write_share(Path::new(&self.share_path), &plan) {
                                Ok(()) => "Base design exported.".into(),
                                Err(e) => e,
                            });
                    }
                    let model = ui.add_enabled(
                        pieces > 0 && self.picker.is_none(),
                        egui::Button::new("Export 3D"),
                    );
                    if pieces == 0 {
                        model
                            .clone()
                            .disabled_hover_text_once("Add pieces to the base plan first.");
                    } else if self.picker.is_some() {
                        model
                            .clone()
                            .disabled_hover_text_once("A file picker is already open.");
                    }
                    if model.clicked()
                        && let Some(base) = current_base.cloned()
                    {
                        let name = if self.share_name.trim().is_empty() {
                            "My Base".into()
                        } else {
                            self.share_name.trim().to_owned()
                        };
                        self.begin_model_picker(ctx, name, base);
                    }
                    if ui.button("Load Plan File").clicked() {
                        self.read_shared();
                    }
                });
            });
            if let Some(plan) = &self.shared
                && let Some(base) = &plan.base
            {
                let mut export_model = false;
                card(ui, |ui| {
                    ui.strong(format!("Ready to Load: {}", plan.name));
                    let count = |key| base[key].as_array().map(Vec::len).unwrap_or(0).to_string();
                    metrics(
                        ui,
                        &[
                            ("Base Pieces", count("placements")),
                            ("Attachments", count("attachments")),
                            ("Free-standing", count("free_placements")),
                        ],
                    );
                    let preview_error = crate::companion_model::validate_base_value(base).err();
                    let floorplan_key = match &preview_error {
                        Some(error) => format!("invalid:{error}"),
                        None => format!(
                            "{}:{}:{}:{}:{}",
                            plan.name,
                            count("placements"),
                            count("attachments"),
                            count("free_placements"),
                            floorplan_plan_key(base)
                        ),
                    };
                    if self.shared_floorplan_key != floorplan_key {
                        self.shared_floorplan_key = floorplan_key;
                        self.shared_floorplan = Default::default();
                    }
                    if let Some(error) = &preview_error {
                        ui.colored_label(crate::ui_polish::RED(), error);
                    } else {
                        base_floorplan(
                            ui,
                            &self.floorplan_catalog,
                            self.floorplan_version,
                            base,
                            &mut self.shared_floorplan,
                        );
                    }
                    // Mode switch, not a checkbox; replacing is
                    // destructive and confirms like the other
                    // Replace current plan paths.
                    crate::ui_polish::button_group(ui, |ui| {
                        ui.selectable_value(&mut self.replace, false, "Add to Plan");
                        ui.selectable_value(&mut self.replace, true, "Replace Current Plan");
                    });
                    if self.replace && self.confirm_replace_base {
                        ui.colored_label(
                            crate::ui_polish::RED(),
                            "Replace the current base plan with this design? Unsaved changes to it are discarded. You can undo with Ctrl/Cmd+Z in Base Planning.",
                        );
                        crate::ui_polish::button_group(ui, |ui| {
                            if ui.button("Cancel").clicked() {
                                self.confirm_replace_base = false;
                            }
                            if ui
                                .add(crate::ui_polish::danger_button("Replace Base Plan"))
                                .clicked()
                            {
                                self.confirm_replace_base = false;
                                *action = Some(Action::Base {
                                    plan: base.clone(),
                                    replace: true,
                                });
                            }
                        });
                    } else if self.replace {
                        if ui
                            .add(crate::ui_polish::danger_button("Replace Base Plan…"))
                            .clicked()
                        {
                            self.confirm_replace_base = true;
                        }
                    } else if ui.button("Add to Plan").clicked() {
                        *action = Some(Action::Base {
                            plan: base.clone(),
                            replace: false,
                        });
                    }
                    let model =
                        ui.add_enabled(self.picker.is_none(), egui::Button::new("Export 3D"));
                    if self.picker.is_some() {
                        model
                            .clone()
                            .disabled_hover_text_once("A file picker is already open.");
                    }
                    if model.clicked() {
                        export_model = true;
                    }
                    ui.weak("Save to Keep Changes")
                        .hover_text_once("Base changes remain unsaved until you save them.");
                });
                if export_model {
                    self.begin_model_picker(ctx, plan.name.clone(), base.clone());
                }
            }
        });
    }
}
/// Accept older files, but only expose their base design. The removed sharing
/// sections can never modify food, garden, crafting, markers or locations.
fn base_only(mut plan: SharedPlan) -> Result<SharedPlan, String> {
    if plan.game_id != crate::game_profile::active().id() {
        // Game label, never the raw stored id.
        let owner = crate::game_profile::Game::from_legacy_id(Some(&plan.game_id))
            .map(|game| game.label())
            .unwrap_or("another game");
        return Err(format!(
            "This design belongs to {owner}. Switch games before opening it."
        ));
    }
    let Some(base) = plan.base.as_ref() else {
        return Err("This file contains no base design.".into());
    };
    // Counts/structure gate before the preview hashes or draws it.
    crate::companion_model::validate_base_value(base)?;
    if base["placements"].as_array().is_none_or(|v| v.is_empty()) {
        return Err("This file contains no base design.".into());
    }
    plan.crafting.clear();
    plan.markers.clear();
    plan.sites.clear();
    plan.farm = None;
    Ok(plan)
}
/// Use a same-directory private temporary file. Renaming never follows a target
/// symlink; failures leave an existing export intact.
fn write_share(path: &Path, plan: &SharedPlan) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("Choose an export filename.".into());
    }
    let bytes = plan.encode()?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if !parent.is_dir() {
        return Err("Choose an existing export folder.".into());
    }
    crate::persistence::write_bytes(path, &bytes)
        .map_err(|e| format!("Cannot export this plan: {e}"))
}

/// Split off suspended partition attachments; returns the rest
/// and how many were suspended.
fn without_suspended_partitions(
    attachments: Vec<crate::base_planner_rules::Attachment>,
) -> (Vec<crate::base_planner_rules::Attachment>, usize) {
    let before = attachments.len();
    let kept: Vec<_> = attachments
        .into_iter()
        .filter(|a| !matches!(a.tech.as_str(), "BasePartition" | "BasePartitionDoor"))
        .collect();
    let suspended = before - kept.len();
    (kept, suspended)
}

fn parse_free_placements(
    plan: &Value,
) -> Result<Vec<crate::base_planner_rules::FreePlacement>, String> {
    match plan.get("free_placements") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|error| format!("Could not read this base design: {error}")),
    }
}

pub(super) fn base_floorplan(
    ui: &mut egui::Ui,
    catalog: &crate::base_planner_rules::PieceCatalog,
    floorplan_version: u64,
    plan: &Value,
    state: &mut crate::base_floorplan::FloorplanState,
) {
    if let Err(error) = crate::companion_model::validate_base_value(plan) {
        ui.colored_label(crate::ui_polish::RED(), error);
        return;
    }
    let placements: Vec<crate::base_planner_rules::Placement> =
        match serde_json::from_value(plan["placements"].clone()) {
            Ok(placements) => placements,
            Err(error) => {
                ui.colored_label(
                    crate::ui_polish::RED(),
                    format!("Could not read this base design: {error}"),
                );
                return;
            }
        };
    if placements.is_empty() {
        return;
    }
    let attachments: Vec<crate::base_planner_rules::Attachment> = match plan.get("attachments") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => match serde_json::from_value(value.clone()) {
            Ok(attachments) => attachments,
            Err(error) => {
                ui.colored_label(
                    crate::ui_polish::RED(),
                    format!("Could not read this base design: {error}"),
                );
                return;
            }
        },
    };
    let free_placements = match parse_free_placements(plan) {
        Ok(free_placements) => free_placements,
        Err(error) => {
            ui.colored_label(crate::ui_polish::RED(), error);
            return;
        }
    };
    // Suspended partitions never render in previews, matching the
    // planner: legacy partition attachments and the plan's
    // disabled_partitions are counted in the omitted badge instead.
    let (attachments, suspended) = without_suspended_partitions(attachments);
    let suspended = suspended
        + plan["disabled_partitions"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0);
    let height = crate::base_floorplan::total_height(ui, 220.0);
    crate::base_floorplan::show(
        ui,
        catalog,
        &placements,
        &attachments,
        &free_placements,
        state,
        height,
        floorplan_version,
        suspended,
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_shares_only_load_base_designs() {
        let mut plan = SharedPlan::empty("Legacy".into());
        plan.base =
            Some(serde_json::json!({"placements":[{"tech":"BaseRoom","position":[0,0,0]}]}));
        plan.crafting.insert("recipe".into(), 12);
        plan.markers.push(crate::companion_model::Marker::default());
        plan.sites.push(crate::companion_model::Site::default());
        plan.farm = Some(Farm::default());
        let plan = base_only(plan).unwrap();
        assert!(plan.base.is_some());
        assert!(plan.crafting.is_empty());
        assert!(plan.markers.is_empty());
        assert!(plan.sites.is_empty());
        assert!(plan.farm.is_none());
        let json: Value = serde_json::from_slice(&plan.encode().unwrap()).unwrap();
        assert!(json.get("crafting").is_none());
        assert!(json.get("markers").is_none());
        assert!(json.get("sites").is_none());
        assert!(json.get("farm").is_none());
        assert!(base_only(SharedPlan::empty("No base".into())).is_err());
    }
    #[test]
    fn share_file_is_single_document_without_asset_data() {
        let dir = std::env::temp_dir().join(format!("atlas-share-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.atlasplan");
        let p = SharedPlan::empty("My plan".into());
        write_share(&path, &p).unwrap();
        assert_eq!(
            SharedPlan::decode(&std::fs::read(path).unwrap())
                .unwrap()
                .name,
            "My plan"
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shared_free_placements_round_trip_and_parse_for_preview() {
        let mut plan = SharedPlan::empty("Free".into());
        plan.base = Some(serde_json::json!({
            "placements":[{"id":1,"base_id":10,"tech":"BaseRoom","position":[0,0,0],"yaw":0}],
            "attachments":[],
            "free_placements":[{"id":2,"base_id":10,"tech":"Fabricator","position":[1,2,3],"rotation":[0,std::f32::consts::FRAC_1_SQRT_2,0,std::f32::consts::FRAC_1_SQRT_2],"charging":false,"temperature":20}]
        }));
        let decoded = SharedPlan::decode(&plan.encode().unwrap()).unwrap();
        let base = base_only(decoded).unwrap().base.unwrap();
        let free = parse_free_placements(&base).unwrap();
        assert_eq!(free.len(), 1);
        assert_eq!(free[0].tech, "Fabricator");
        assert_eq!(free[0].position, [1.0, 2.0, 3.0]);
        assert!((free[0].rotation[1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.000001);
        assert!(
            parse_free_placements(&serde_json::json!({}))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn suspended_partitions_are_excluded_from_previews() {
        let attachment = |id: u64, tech: &str| crate::base_planner_rules::Attachment {
            id,
            parent_id: 1,
            tech: tech.into(),
            ..Default::default()
        };
        let (kept, suspended) = without_suspended_partitions(vec![
            attachment(2, "BasePartition"),
            attachment(3, "BasePartitionDoor"),
            attachment(4, "Fabricator"),
        ]);
        assert_eq!(suspended, 2);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].tech, "Fabricator");
    }

    #[test]
    fn wrong_game_error_uses_game_label_not_raw_id() {
        let active = crate::game_profile::active();
        let other = crate::game_profile::Game::ALL
            .into_iter()
            .find(|game| *game != active)
            .unwrap();
        let mut plan = SharedPlan::empty("Other".into());
        plan.game_id = other.id().into();
        plan.base =
            Some(serde_json::json!({"placements":[{"tech":"BaseRoom","position":[0,0,0]}]}));
        let error = base_only(plan).err().unwrap();
        assert!(error.contains(other.label()), "{error}");
        assert!(!error.contains(other.id()), "{error}");
    }
}
