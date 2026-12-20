//! Authored map choices and bounded manifest reads; tile trees are never scanned by the UI.
use eframe::egui;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Request {
    pub background: bool,
    pub id: String,
    pub part: String,
    pub action: String,
}
#[derive(Clone, Debug, Deserialize)]
pub struct OptionRecord {
    pub id: String,
    pub source: String,
    pub label: String,
    pub detail_numerator: u32,
    pub detail_denominator: u32,
    pub cell_metres: f64,
    pub raster_resolution: u32,
}
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Status {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub mesh_ready: bool,
    #[serde(default)]
    pub textures_ready: bool,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub mesh_bytes: u64,
    #[serde(default)]
    pub textures_bytes: u64,
}
pub fn options() -> Vec<OptionRecord> {
    static OPTIONS: std::sync::OnceLock<Vec<OptionRecord>> = std::sync::OnceLock::new();
    OPTIONS
        .get_or_init(|| {
            serde_json::from_str(include_str!("../distribution/map-import-options.json"))
                .expect("Authored map options")
        })
        .iter()
        .filter(|o| crate::game_profile::capabilities().scanner_terrain || o.source == "full")
        .cloned()
        .collect()
}
pub fn statuses(root: &Path) -> Vec<Status> {
    let mut statuses = vec![Status {
        id: "legacy".into(),
        label: "Existing Map".into(),
        source: "legacy".into(),
        mesh_ready: root.join("mesh3d/index.json").is_file(),
        textures_ready: root.join("terrain-colours/index.json").is_file(),
        ..Default::default()
    }];
    for option in options() {
        let mut status = std::fs::read(
            root.join("map-imports")
                .join(&option.id)
                .join("profile.json"),
        )
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Status>(&bytes).ok())
        .filter(|status| status.id == option.id)
        .unwrap_or_default();
        status.id = option.id;
        status.label = option.label;
        status.source = option.source;
        statuses.push(status);
    }
    statuses
}
pub fn available(root: &Path) -> Vec<Status> {
    statuses(root)
        .into_iter()
        .filter(|s| s.id == "legacy" || s.mesh_ready)
        .collect()
}
pub fn root_for(root: &Path, id: &str) -> PathBuf {
    if options().iter().any(|option| option.id == id) {
        root.join("map-imports").join(id)
    } else {
        root.to_path_buf()
    }
}
fn size(bytes: u64) -> String {
    crate::format::size_bytes(bytes)
}
/// Source column text: the authored label without its detail suffix
/// ("Full Mesh, 1/2 m" -> "Full Mesh").
fn source_label(option: &OptionRecord) -> &str {
    option
        .label
        .split_once(", ")
        .map_or(&option.label, |(source, _)| source)
}
/// Detail column text: the mesh spacing as an exact fraction.
fn detail_label(option: &OptionRecord) -> String {
    if option.detail_denominator == 1 {
        format!("{} m", option.detail_numerator)
    } else {
        format!(
            "{}/{} m",
            option.detail_numerator, option.detail_denominator
        )
    }
}
/// Estimated size/time for the parts not yet imported, or `None`
/// when both mesh and textures are already imported: an estimate
/// beside a finished import is noise, and a partial import only
/// needs the missing part estimated.
fn missing_estimate(option: &OptionRecord, status: &Status) -> Option<(f64, f64)> {
    let full = option.source == "full";
    match (status.mesh_ready, status.textures_ready) {
        (true, true) => None,
        (false, false) => Some(crate::estimates::map(option.cell_metres, full, true)),
        (false, true) => Some(crate::estimates::map(option.cell_metres, full, false)),
        (true, false) => {
            let with = crate::estimates::map(option.cell_metres, full, true);
            let without = crate::estimates::map(option.cell_metres, full, false);
            Some((with.0 - without.0, with.1 - without.1))
        }
    }
}
/// Size column lines: the saved size once anything is imported,
/// and the missing parts' estimate while anything is missing.
/// Nothing imported shows only the estimate, never "0 B".
fn size_lines(option: &OptionRecord, status: &Status) -> (Option<String>, Option<String>) {
    let saved = (status.mesh_ready || status.textures_ready || status.bytes > 0)
        .then(|| size(status.bytes));
    let estimate = missing_estimate(option, status)
        .map(|(bytes, seconds)| crate::estimates::range(bytes, seconds));
    (saved, estimate)
}
pub fn panel(ui: &mut egui::Ui, root: &Path, busy: bool) -> Option<Request> {
    let mut request = None;
    {
        ui.label(
            "Save each source and detail separately, then select a saved map from the map toolbar.",
        );
        ui.weak("Sub-metre settings retain finer smoothed surfaces; source voxels are 1 m. Height grids are capped at 1 m.");
        let core_ready = [
            "metadata.json",
            "biomes.bin",
            "slots.bin",
            "cave-batches.json",
        ]
        .iter()
        .all(|name| root.join(name).is_file());
        if !core_ready {
            ui.label("Import the core map data before adding map imports.");
        }
        let background_id = ui.id().with("map_import_background");
        let mut background = ui
            .ctx()
            .data_mut(|data| data.get_temp::<bool>(background_id))
            .unwrap_or(false);
        ui.checkbox(&mut background, "Import in Background").on_hover_text("Queue imports using the last selected game installation. Continue using any tab while they run.");
        ui.ctx()
            .data_mut(|data| data.insert_temp(background_id, background));
        let part_id = ui.id().with("map_import_global_part");
        let mut part = ui
            .ctx()
            .data_mut(|data| data.get_temp::<String>(part_id))
            .unwrap_or_else(|| "all".into());
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("map_import_global_part")
                .selected_text(match part.as_str() {
                    "mesh" => "Mesh",
                    "textures" => "Textures",
                    _ => "Mesh + textures",
                })
                .show_ui(ui, |ui| {
                    for (value, label) in [
                        ("all", "Mesh + textures"),
                        ("mesh", "Mesh"),
                        ("textures", "Textures"),
                    ] {
                        ui.selectable_value(&mut part, value.into(), label);
                    }
                });
            for (action, label) in [
                ("import", "Import All Missing"),
                ("reimport", "Reimport All"),
                ("delete", "Delete all\u{2026}"),
            ] {
                let button = if action == "delete" {
                    crate::ui_polish::danger_button(label)
                } else {
                    egui::Button::new(label)
                };
                let response = ui.add_enabled(!busy && (core_ready || action == "delete"), button);
                if busy {
                    response.on_disabled_hover_text("Wait for the current import to finish.");
                } else if !core_ready && action != "delete" {
                    response.on_disabled_hover_text("Import the core map data first.");
                } else if response.clicked() {
                    request = Some(Request {
                        background: background && action != "delete",
                        id: "all".into(),
                        part: part.clone(),
                        action: action.into(),
                    });
                }
            }
        });
        ui.ctx().data_mut(|data| data.insert_temp(part_id, part));
        ui.weak(format!(
            "Importing all {} maps can take substantial time and disk space. Deleting a mesh also removes its textures.",
            match options().len() {
                6 => "six".to_owned(),
                9 => "nine".to_owned(),
                count => count.to_string(),
            }
        ));
        // A table with explicit column widths, not a grid: grid
        // columns bootstrap from the previous frame inside the
        // wrap-mode scroll areas and strand labels wrapping in a
        // narrow left column (see data_manager rows). Source and
        // Detail are measured from the catalogue, the mesh/textures
        // button pairs are measured so they never wrap, and Size
        // takes the slack so its estimate line wraps only when the
        // window is genuinely narrow (the section then scrolls
        // sideways rather than squeezing the buttons).
        let gap = 16.0;
        let pair_width = crate::ui_polish::button_width(ui, "Reimport")
            + crate::ui_polish::button_width(ui, "Delete\u{2026}")
            + ui.spacing().item_spacing.x;
        let catalogue = options();
        let source_width = catalogue
            .iter()
            .map(|option| crate::ui_polish::text_width(ui, source_label(option)))
            .fold(crate::ui_polish::text_width(ui, "Source"), f32::max)
            + crate::ui_polish::TEXT_PAD;
        let detail_width = catalogue
            .iter()
            .map(|option| crate::ui_polish::text_width(ui, &detail_label(option)))
            .fold(crate::ui_polish::text_width(ui, "Detail"), f32::max)
            + crate::ui_polish::TEXT_PAD;
        let size_width =
            (ui.available_width() - source_width - detail_width - pair_width * 2.0 - gap * 4.0)
                .max(140.0);
        let widths = [
            source_width,
            detail_width,
            pair_width,
            pair_width,
            size_width,
        ];
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (width, title) in widths
                .into_iter()
                .zip(["Source", "Detail", "Mesh", "Textures", "Size"])
            {
                crate::ui_polish::left_label(ui, width, egui::RichText::new(title).strong());
            }
        });
        ui.separator();
        for status in statuses(root).into_iter().skip(1) {
            let option = catalogue
                .iter()
                .find(|o| o.id == status.id)
                .expect("Catalogue row");
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                crate::ui_polish::left_label(
                    ui,
                    source_width,
                    egui::RichText::new(source_label(option)),
                )
                .on_hover_text(&status.label);
                crate::ui_polish::left_label(
                    ui,
                    detail_width,
                    egui::RichText::new(detail_label(option)),
                )
                .on_hover_text(format!(
                    "Mesh spacing: {}/{} m ({:.6} m). Height grid: {} m.",
                    option.detail_numerator,
                    option.detail_denominator,
                    option.cell_metres,
                    4096 / option.raster_resolution
                ));
                for (part, ready, enabled) in [
                    ("mesh", status.mesh_ready, core_ready),
                    (
                        "textures",
                        status.textures_ready,
                        core_ready && status.mesh_ready,
                    ),
                ] {
                    ui.vertical(|ui| {
                        ui.set_width(pair_width);
                        ui.label(if ready { "Imported" } else { "Not imported" });
                        ui.horizontal(|ui| {
                            let import = ui.add_enabled(
                                !busy && enabled,
                                egui::Button::new(if ready { "Reimport" } else { "Import" }),
                            );
                            if busy {
                                import.on_disabled_hover_text(
                                    "Wait for the current import to finish.",
                                );
                            } else if !enabled {
                                import.on_disabled_hover_text(if part == "textures" {
                                    "Import the core map data and this mesh first."
                                } else {
                                    "Import the core map data first."
                                });
                            } else if import.clicked() {
                                request = Some(Request {
                                    background,
                                    id: status.id.clone(),
                                    part: part.into(),
                                    action: if ready { "reimport" } else { "import" }.into(),
                                });
                            }
                            let delete = ui.add_enabled(
                                !busy && ready,
                                crate::ui_polish::danger_button("Delete\u{2026}"),
                            );
                            if busy {
                                delete.on_disabled_hover_text(
                                    "Wait for the current import to finish.",
                                );
                            } else if !ready {
                                delete.on_disabled_hover_text("Nothing imported to delete.");
                            } else if delete.clicked() {
                                request = Some(Request {
                                    background: false,
                                    id: status.id.clone(),
                                    part: part.into(),
                                    action: "delete".into(),
                                });
                            }
                        });
                    });
                }
                let (saved, estimate) = size_lines(option, &status);
                ui.vertical(|ui| {
                    ui.set_width(size_width);
                    if let Some(saved) = &saved {
                        ui.label(saved);
                    }
                    if let Some(estimate) = &estimate {
                        ui.add(
                            egui::Label::new(egui::RichText::new(estimate).weak())
                                .wrap()
                                .halign(egui::Align::Min),
                        )
                        .on_hover_text(estimate);
                    }
                })
                .response
                .on_hover_text(format!(
                    "Mesh and grids: {}, Textures: {}",
                    size(status.mesh_bytes),
                    size(status.textures_bytes)
                ));
            });
        }
    }
    request
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_has_independent_sources_and_rational_details() {
        let records = options();
        assert_eq!(records.len(), 9);
        assert_eq!(records.iter().filter(|o| o.source == "mini2").count(), 3);
        assert_eq!(records.iter().filter(|o| o.source == "full").count(), 6);
        assert_eq!(
            records
                .iter()
                .find(|o| o.id == "full-third")
                .unwrap()
                .detail_denominator,
            3
        );
    }
    #[test]
    fn saved_manifest_controls_available_choices_without_mesh_walks() {
        let root =
            std::env::temp_dir().join(format!("atlas-map-import-manifest-{}", std::process::id()));
        let profile = root.join("map-imports/mini2-1m");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(
            profile.join("profile.json"),
            r#"{"id":"mini2-1m","mesh_ready":true,"textures_ready":false,"bytes":1234}"#,
        )
        .unwrap();
        let choices = available(&root);
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].id, "legacy");
        assert_eq!(choices[1].id, "mini2-1m");
        assert_eq!(choices[1].bytes, 1234);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn table_columns_split_source_and_detail() {
        for option in options() {
            assert_eq!(
                format!("{}, {}", source_label(&option), detail_label(&option)),
                option.label
            );
        }
        let third = options()
            .into_iter()
            .find(|o| o.id == "full-third")
            .unwrap();
        assert_eq!(source_label(&third), "Full Mesh");
        assert_eq!(detail_label(&third), "1/3 m");
    }
    #[test]
    fn estimates_only_for_missing_parts() {
        let option = options().into_iter().find(|o| o.id == "full-1m").unwrap();
        let none = Status::default();
        let (saved, estimate) = size_lines(&option, &none);
        assert_eq!(saved, None, "nothing imported shows no 0 B");
        assert!(estimate.unwrap().contains("Estimated size"));
        let mesh_only = Status {
            mesh_ready: true,
            bytes: 2048,
            ..Default::default()
        };
        let (saved, estimate) = size_lines(&option, &mesh_only);
        assert_eq!(saved.as_deref(), Some("2.0 KB"));
        let textures_estimate = estimate.unwrap();
        let both_estimate = missing_estimate(&option, &none).unwrap();
        let textures_only = missing_estimate(&option, &mesh_only).unwrap();
        assert!(textures_only.0 < both_estimate.0 && textures_only.1 < both_estimate.1);
        assert!(textures_estimate.contains("time"));
        let done = Status {
            mesh_ready: true,
            textures_ready: true,
            bytes: 4096,
            ..Default::default()
        };
        let (saved, estimate) = size_lines(&option, &done);
        assert_eq!(saved.as_deref(), Some("4.0 KB"));
        assert_eq!(estimate, None, "finished import shows no estimate");
    }
    #[test]
    fn unknown_ids_cannot_escape_root() {
        let root = Path::new("/private/test");
        assert_eq!(root_for(root, "../../escape"), root);
        assert_eq!(
            root_for(root, "mini2-1m"),
            root.join("map-imports/mini2-1m")
        );
    }
}
