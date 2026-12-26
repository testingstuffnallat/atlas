use super::*;
use crate::ui_polish::HoverTextOnce as _;
use std::io::Read;
/// Base-layout diagram room fill (diagram categorical, muted teal).
const DIAGRAM_ROOM_FILL: Color32 = Color32::from_rgb(38, 99, 114);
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
            let p = Path::new(self.share_path.trim());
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
        input: Option<ShareInput>,
        action: &mut Option<Action>,
    ) {
        crate::ui_polish::central_scroll(ui, "base-sharing-page", |ui| {
            let pieces = input
                .as_ref()
                .and_then(|i| i.base["placements"].as_array())
                .map(Vec::len)
                .unwrap_or(0);
            card(ui, |ui| {
                ui.strong("Share a base design");
                ui.add(
                    egui::TextEdit::singleline(&mut self.share_name)
                        .hint_text("Base plan name")
                        .desired_width(ui.available_width()),
                );
                metrics(ui, &[("Base Pieces", pieces.to_string())]);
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
                        Some("Path to a .atlasplan file"),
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
                        self.status.set(
                            match write_share(Path::new(self.share_path.trim()), &plan) {
                                Ok(()) => "Base design exported.".into(),
                                Err(e) => e,
                            },
                        );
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
                    ui.strong(format!("Ready to load: {}", plan.name));
                    let count = |key| base[key].as_array().map(Vec::len).unwrap_or(0).to_string();
                    metrics(
                        ui,
                        &[
                            ("Base Pieces", count("placements")),
                            ("Interior pieces", count("attachments")),
                        ],
                    );
                    base_diagram(ui, base);
                    // Mode switch, not a checkbox; replacing is
                    // destructive and confirms like the other
                    // Replace current plan paths.
                    crate::ui_polish::button_group(ui, |ui| {
                        ui.selectable_value(&mut self.replace, false, "Add to current plan");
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
                    } else if ui.button("Add to current base plan").clicked() {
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
                    ui.weak("Base changes remain unsaved until you save them.");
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
        return Err(format!(
            "This design belongs to {}. Switch games before opening it.",
            plan.game_id
        ));
    }
    if plan
        .base
        .as_ref()
        .is_none_or(|b| b["placements"].as_array().is_none_or(|v| v.is_empty()))
    {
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

pub(super) fn base_diagram(ui: &mut egui::Ui, plan: &Value) {
    let Some(pieces) = plan["placements"].as_array().filter(|v| !v.is_empty()) else {
        return;
    };
    let points = pieces
        .iter()
        .filter_map(|p| {
            let v = p["position"].as_array()?;
            Some((
                v.first()?.as_f64()? as f32,
                v.get(2)?.as_f64()? as f32,
                label(p, "tech"),
            ))
        })
        .collect::<Vec<_>>();
    if points.is_empty() {
        return;
    }
    let minx = points.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
    let maxx = points.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max);
    let minz = points.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
    let maxz = points.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 180.), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        crate::ui_polish::CARD_RADIUS,
        crate::ui_polish::TEXT_EDIT_FILL(),
    );
    let scale = ((rect.width() - 30.) / (maxx - minx + 15.))
        .min((rect.height() - 30.) / (maxz - minz + 15.));
    let center = [(minx + maxx) / 2., (minz + maxz) / 2.];
    for (x, z, tech) in points.iter().take(5000) {
        let p = rect.center() + egui::vec2((x - center[0]) * scale, -(z - center[1]) * scale);
        let r = (scale * 2.).clamp(2., 12.);
        if tech.contains("Room") || tech.contains("Moonpool") {
            painter.circle_filled(p, r, DIAGRAM_ROOM_FILL);
            painter.circle_stroke(p, r, Stroke::new(1_f32, ACCENT()));
        } else {
            painter.rect_filled(
                egui::Rect::from_center_size(p, egui::vec2(r * 1.5, r * 1.5)),
                2.,
                ACCENT(),
            );
        }
    }
    crate::ui_polish::painted_label(
        &painter,
        rect.left_bottom() + egui::vec2(8., -8.),
        egui::Align2::LEFT_BOTTOM,
        "Layout preview – top down",
        crate::ui_polish::diagram_font(ui, 0.61),
        MUTED(),
        (rect.width() - 16.).max(1.),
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
}
