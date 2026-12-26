//! Authored map choices and bounded manifest reads; tile trees are never scanned by the UI.
use eframe::egui;
use crate::ui_polish::HoverTextOnce as _;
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
    #[serde(default)]
    pub mesh_depth_ready: bool,
    #[serde(default)]
    pub mesh_depth_bytes: u64,
    #[serde(default)]
    pub mesh_depth_resolution: usize,
}
fn catalogue() -> &'static [OptionRecord] {
    static OPTIONS: std::sync::OnceLock<Vec<OptionRecord>> = std::sync::OnceLock::new();
    OPTIONS.get_or_init(|| {
        serde_json::from_str(include_str!("../distribution/map-import-options.json"))
            .expect("Authored map options")
    })
}

/// Map options for one named game. Background jobs must use their
/// own game's options, never the active game's: Below Zero has no
/// Mini2 profiles, and a Subnautica job queued while Below Zero is
/// active still imports Mini2.
pub fn options_for(game: crate::game_profile::Game) -> Vec<OptionRecord> {
    catalogue()
        .iter()
        .filter(|o| game.capabilities().scanner_terrain || o.source == "full")
        .cloned()
        .collect()
}

pub fn options() -> Vec<OptionRecord> {
    options_for(crate::game_profile::active())
}
pub fn statuses(root: &Path) -> Vec<Status> {
    statuses_for(crate::game_profile::active(), root)
}

pub fn statuses_for(game: crate::game_profile::Game, root: &Path) -> Vec<Status> {
    let mut statuses = vec![Status {
        id: "legacy".into(),
        label: "Existing Map".into(),
        source: "legacy".into(),
        mesh_ready: root.join("mesh3d/index.json").is_file(),
        textures_ready: root.join("terrain-colours/index.json").is_file(),
        ..Default::default()
    }];
    for option in options_for(game) {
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
        // Older profile records predate Mesh Depth accounting;
        // the sidecar manifest is the bounded source of truth.
        if let Some((bytes, resolution)) =
            crate::mesh_depth::manifest_info(&root.join("map-imports").join(&status.id))
        {
            if status.mesh_depth_bytes == 0 {
                status.bytes += bytes;
            }
            status.mesh_depth_ready = true;
            status.mesh_depth_bytes = bytes;
            status.mesh_depth_resolution = resolution;
        }
        statuses.push(status);
    }
    statuses
}
pub fn available(root: &Path) -> Vec<Status> {
    available_for(crate::game_profile::active(), root)
}

pub fn available_for(game: crate::game_profile::Game, root: &Path) -> Vec<Status> {
    statuses_for(game, root)
        .into_iter()
        .filter(|s| {
            if s.id == "legacy" {
                // Legacy core map is gated like a profile mesh: a
                // failed core import must not present stale terrain
                // as the available map.
                return s.mesh_ready
                    && !crate::import_failures::any_failed_for_data(
                        root,
                        crate::import_failures::gate_keys("map"),
                    );
            }
            s.mesh_ready
                && !crate::import_failures::failed_for_data(root, &format!("map:{}:mesh", s.id))
        })
        .collect()
}
/// Stored map-import selection wins. The legacy core map is only an
/// internal fallback when no map import exists; it is not a dropdown
/// choice, so a stored legacy selection migrates to the default map
/// import, or the first imported map when the default is absent.
pub fn default_selected(available: &[Status], stored: Option<&str>) -> String {
    default_selected_for(crate::game_profile::active(), available, stored)
}

pub fn default_selected_for(
    game: crate::game_profile::Game,
    available: &[Status],
    stored: Option<&str>,
) -> String {
    if let Some(stored) =
        stored.filter(|id| *id != "legacy" && available.iter().any(|status| status.id == *id))
    {
        return stored.to_owned();
    }
    let default = game.capabilities().default_map_profile;
    if available.iter().any(|status| status.id == default) {
        return default.to_owned();
    }
    available
        .iter()
        .find(|status| status.id != "legacy")
        .map(|status| status.id.clone())
        .unwrap_or_else(|| "legacy".into())
}
pub fn root_for(root: &Path, id: &str) -> PathBuf {
    // Any catalogue id, not only the active game's options: a
    // background job for the other game must resolve its profile
    // folder, not fall back to the core dataset root.
    if catalogue().iter().any(|option| option.id == id) {
        root.join("map-imports").join(id)
    } else {
        root.to_path_buf()
    }
}
fn size(bytes: u64) -> String {
    crate::format::size_bytes(bytes)
}
/// Source column text: the authored label without its detail suffix
/// ("Full Mesh – 1/2 m" -> "Full Mesh").
fn display_label(option: &OptionRecord) -> String {
    crate::identifiers::id_label(source_label(option), &option.id)
}
fn source_label(option: &OptionRecord) -> &str {
    option
        .label
        .split_once(" – ")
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
fn missing_estimate(
    game: crate::game_profile::Game,
    option: &OptionRecord,
    status: &Status,
) -> Option<(f64, f64)> {
    let full = option.source == "full";
    match (status.mesh_ready, status.textures_ready) {
        (true, true) => None,
        (false, false) => Some(crate::estimates::map(
            option.cell_metres,
            full,
            true,
            game == crate::game_profile::Game::BelowZero,
        )),
        (false, true) => Some(crate::estimates::map(
            option.cell_metres,
            full,
            false,
            game == crate::game_profile::Game::BelowZero,
        )),
        (true, false) => {
            let with = crate::estimates::map(
                option.cell_metres,
                full,
                true,
                game == crate::game_profile::Game::BelowZero,
            );
            let without = crate::estimates::map(
                option.cell_metres,
                full,
                false,
                game == crate::game_profile::Game::BelowZero,
            );
            Some((with.0 - without.0, with.1 - without.1))
        }
    }
}
/// Size column lines: the saved size once anything is imported,
/// and the missing parts' estimate while anything is missing.
/// Nothing imported shows only the estimate, never "0 B".
fn size_lines(
    game: crate::game_profile::Game,
    option: &OptionRecord,
    status: &Status,
) -> (Option<String>, Option<String>) {
    let saved = (status.mesh_ready || status.textures_ready || status.bytes > 0)
        .then(|| size(status.bytes));
    let estimate = missing_estimate(game, option, status)
        .map(|(bytes, seconds)| crate::estimates::range(bytes, seconds));
    (saved, estimate)
}
#[derive(Clone, Copy, Debug)]
struct TableLayout {
    gap: f32,
    source: f32,
    detail: f32,
    pair: f32,
    size: f32,
    stack_buttons: bool,
}
impl TableLayout {
    #[cfg(test)]
    fn total(self) -> f32 {
        self.source + self.detail + self.pair * 2.0 + self.size + self.gap * 4.0
    }
}
/// Fit the table to the panel instead of giving Size a minimum width
/// that pushes the whole section into horizontal scrolling. Size
/// absorbs slack first, then the Import/Delete pairs stack, then
/// Source/Detail truncate; the total never exceeds the available
/// width at any usable panel size.
fn table_layout(
    available: f32,
    mut source: f32,
    mut detail: f32,
    import: f32,
    delete: f32,
    status: f32,
    spacing: f32,
) -> TableLayout {
    let available = available.max(0.0);
    let gap = if available >= 560.0 {
        16.0
    } else if available >= 440.0 {
        8.0
    } else {
        4.0
    };
    let mut pair = import + delete + spacing;
    let mut stack_buttons = false;
    let mut size = available - source - detail - pair * 2.0 - gap * 4.0;
    if size < 96.0 {
        stack_buttons = true;
        pair = import.max(delete).max(status);
        size = available - source - detail - pair * 2.0 - gap * 4.0;
    }
    if size < 56.0 {
        let deficit = 56.0 - size;
        let source_room = (source - 52.0).max(0.0);
        let detail_room = (detail - 34.0).max(0.0);
        let room = source_room + detail_room;
        if room > 0.0 {
            let shrink = deficit.min(room);
            source -= shrink * source_room / room;
            detail -= shrink * detail_room / room;
            size = available - source - detail - pair * 2.0 - gap * 4.0;
        }
    }
    if size < 40.0 {
        pair = (pair - (40.0 - size) / 2.0).max(24.0);
        size = available - source - detail - pair * 2.0 - gap * 4.0;
    }
    TableLayout {
        gap,
        source,
        detail,
        pair,
        size: size.max(0.0),
        stack_buttons,
    }
}
fn action_button(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    enabled: bool,
    danger: bool,
) -> egui::Response {
    let button = if danger {
        crate::ui_polish::danger_button(label)
    } else {
        egui::Button::new(label)
    };
    ui.add_enabled_ui(enabled, |ui| {
        ui.add_sized([width, crate::ui_polish::row_height(ui)], button.truncate())
    })
    .inner
}
pub fn panel(
    ui: &mut egui::Ui,
    game: crate::game_profile::Game,
    root: &Path,
    busy: bool,
    mesh_depth_enabled: bool,
) -> Option<Request> {
    let mut request = None;
    {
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
        ui.checkbox(&mut background, "Import in Background").hover_text_once("Queue imports using the last selected game installation. Continue using any tab while they run.");
        ui.ctx()
            .data_mut(|data| data.insert_temp(background_id, background));
        let part_id = ui.id().with("map_import_global_part");
        let mut part = ui
            .ctx()
            .data_mut(|data| data.get_temp::<String>(part_id))
            .unwrap_or_else(|| "all".into());
        crate::ui_polish::button_group(ui, |ui| {
            egui::ComboBox::from_id_salt("map_import_global_part")
                .selected_text(match part.as_str() {
                    "mesh" => "Mesh",
                    "textures" => "Textures",
                    _ => "Mesh and textures",
                })
                .show_ui(ui, |ui| {
                    for (value, label) in [
                        ("all", "Mesh and textures"),
                        ("mesh", "Mesh"),
                        ("textures", "Textures"),
                    ] {
                        ui.selectable_value(&mut part, value.into(), label);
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
                let response = ui.add_enabled(!busy && (core_ready || action == "delete"), button);
                if busy {
                    response.disabled_hover_text_once("Wait for the current import to finish.");
                } else if !core_ready && action != "delete" {
                    response.disabled_hover_text_once("Import the core map data first.");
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
        if mesh_depth_enabled {
            ui.strong("Mesh Depth");
        }
        // A table with explicit column widths, not a grid: grid
        // columns bootstrap from the previous frame inside the
        // wrap-mode scroll areas and strand labels wrapping in a
        // narrow left column (see data_manager rows). The layout
        // fits the available width: Size takes the slack, and at
        // narrow widths the button pairs stack instead of forcing
        // the section to scroll sideways.
        let catalogue = options_for(game);
        let import_width = crate::ui_polish::button_width(ui, "Reimport");
        let delete_width = crate::ui_polish::button_width(ui, "Delete\u{2026}");
        let source_width = catalogue
            .iter()
            .map(|option| crate::ui_polish::text_width(ui, &display_label(option)))
            .fold(crate::ui_polish::text_width(ui, "Source"), f32::max)
            + crate::ui_polish::TEXT_PAD;
        let detail_width = catalogue
            .iter()
            .map(|option| crate::ui_polish::text_width(ui, &detail_label(option)))
            .fold(crate::ui_polish::text_width(ui, "Detail"), f32::max)
            + crate::ui_polish::TEXT_PAD;
        let layout = table_layout(
            // Two points of slack: an exactly-full row can still
            // trip the section's horizontal scrollbar on rounding.
            ui.available_width() - 2.0,
            source_width,
            detail_width,
            import_width,
            delete_width,
            crate::ui_polish::text_width(ui, "Not imported") + crate::ui_polish::TEXT_PAD,
            ui.spacing().item_spacing.x,
        );
        let gap = layout.gap;
        let source_width = layout.source;
        let detail_width = layout.detail;
        let pair_width = layout.pair;
        let size_width = layout.size;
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
        for status in statuses_for(game, root).into_iter().skip(1) {
            let option = catalogue
                .iter()
                .find(|o| o.id == status.id)
                .expect("Catalogue row");
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                crate::ui_polish::left_label(
                    ui,
                    source_width,
                    egui::RichText::new(display_label(option)),
                )
                .hover_text_once(&status.label);
                crate::ui_polish::left_label(
                    ui,
                    detail_width,
                    egui::RichText::new(detail_label(option)),
                )
                .hover_text_once(format!(
                    "Mesh spacing: {}/{} m ({:.6} m). Height grid: {} m.",
                    option.detail_numerator,
                    option.detail_denominator,
                    option.cell_metres,
                    4096 / option.raster_resolution
                ));
                for (part, ready, enabled) in [
                    ("mesh", status.mesh_ready, core_ready),
                    // Textures stay clickable without a mesh: the
                    // request below queues mesh + textures together.
                    ("textures", status.textures_ready, core_ready),
                ] {
                    let failed = crate::import_failures::failed_for_data(
                        root,
                        &format!("map:{}:{part}", status.id),
                    );
                    let ready = ready && !failed;
                    ui.vertical(|ui| {
                        ui.set_width(pair_width);
                        crate::ui_polish::left_label(
                            ui,
                            pair_width,
                            if failed {
                                egui::RichText::new("Failed Import").color(crate::ui_polish::RED())
                            } else {
                                egui::RichText::new(if ready { "Imported" } else { "Not imported" })
                            },
                        );
                        let mut buttons = |ui: &mut egui::Ui| {
                            let import = action_button(
                                ui,
                                if layout.stack_buttons {
                                    pair_width
                                } else {
                                    import_width
                                },
                                if ready { "Reimport" } else { "Import" },
                                !busy && enabled,
                                false,
                            );
                            if busy {
                                import.disabled_hover_text_once(
                                    "Wait for the current import to finish.",
                                );
                            } else if !enabled {
                                import.disabled_hover_text_once("Import the core map data first.");
                            } else {
                                let import = if part == "textures" && !status.mesh_ready {
                                    import.hover_text_once(
                                        "Imports the matching mesh first, then textures.",
                                    )
                                } else {
                                    import
                                };
                                if import.clicked() {
                                    request = Some(Request {
                                        background,
                                        id: status.id.clone(),
                                        part: if part == "textures" && !status.mesh_ready {
                                            "all".into()
                                        } else {
                                            part.into()
                                        },
                                        action: if ready { "reimport" } else { "import" }.into(),
                                    });
                                }
                            }
                            let delete = action_button(
                                ui,
                                if layout.stack_buttons {
                                    pair_width
                                } else {
                                    delete_width
                                },
                                "Delete\u{2026}",
                                !busy && ready,
                                true,
                            );
                            if busy {
                                delete.disabled_hover_text_once(
                                    "Wait for the current import to finish.",
                                );
                            } else if !ready {
                                delete.disabled_hover_text_once("Nothing imported to delete.");
                            } else if delete.clicked() {
                                request = Some(Request {
                                    background: false,
                                    id: status.id.clone(),
                                    part: part.into(),
                                    action: "delete".into(),
                                });
                            }
                        };
                        if layout.stack_buttons {
                            ui.vertical(|ui| buttons(ui));
                        } else {
                            ui.horizontal(|ui| buttons(ui));
                        }
                    });
                }
                // A failed part is missing for estimate purposes,
                // even when stale files from an earlier import remain.
                let mut estimate_status = status.clone();
                if crate::import_failures::failed_for_data(root, &format!("map:{}:mesh", status.id))
                {
                    estimate_status.mesh_ready = false;
                }
                if crate::import_failures::failed_for_data(
                    root,
                    &format!("map:{}:textures", status.id),
                ) {
                    estimate_status.textures_ready = false;
                }
                let (saved, estimate) = size_lines(game, option, &estimate_status);
                ui.vertical(|ui| {
                    ui.set_width(size_width);
                    if let Some(saved) = &saved {
                        ui.add(egui::Label::new(saved).wrap().halign(egui::Align::Min));
                    }
                    if mesh_depth_enabled && status.mesh_ready {
                        let label = if status.mesh_depth_ready {
                            format!(
                                "Mesh Depth {} × {}, {}",
                                status.mesh_depth_resolution,
                                status.mesh_depth_resolution,
                                size(status.mesh_depth_bytes)
                            )
                        } else {
                            "Mesh Depth not generated".into()
                        };
                        ui.add(
                            egui::Label::new(egui::RichText::new(label).weak())
                                .wrap()
                                .halign(egui::Align::Min),
                        );
                        let generate = ui.add_enabled(
                            !busy,
                            egui::Button::new(if status.mesh_depth_ready {
                                "Regenerate Mesh Depth"
                            } else {
                                "Generate Mesh Depth"
                            })
                            .truncate(),
                        );
                        if busy {
                            generate
                                .disabled_hover_text_once("Wait for the current import to finish.");
                        } else if generate.clicked() {
                            request = Some(Request {
                                background,
                                id: status.id.clone(),
                                part: "mesh-depth".into(),
                                action: "generate".into(),
                            });
                        }
                    }
                    if let Some(estimate) = &estimate {
                        ui.add(
                            egui::Label::new(egui::RichText::new(estimate).weak())
                                .wrap()
                                .halign(egui::Align::Min),
                        )
                        .hover_text_once(estimate);
                    }
                })
                .response
                .hover_text_once(format!(
                    "Mesh and grids: {}, Textures: {}, Mesh Depth: {}",
                    size(status.mesh_bytes),
                    size(status.textures_bytes),
                    size(status.mesh_depth_bytes)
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
        assert_eq!(
            records.iter().find(|o| o.id == "full-1m").unwrap().label,
            "Full Mesh – 1 m",
            "the Map switcher uses the authored en-dash label"
        );
    }
    #[test]
    fn options_are_per_game_not_active_game() {
        assert_eq!(options_for(crate::game_profile::Game::Subnautica).len(), 9);
        let bz = options_for(crate::game_profile::Game::BelowZero);
        assert_eq!(bz.len(), 6);
        assert!(bz.iter().all(|o| o.source == "full"));
        // Root resolution works for the other game's profile ids.
        let root = Path::new("/private/test");
        assert_eq!(
            root_for(root, "mini2-1m"),
            root.join("map-imports/mini2-1m")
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
        // No legacy core mesh exists, so legacy is not an available
        // choice; only the ready profile is.
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].id, "mini2-1m");
        assert_eq!(choices[0].bytes, 1234);
        // A failed legacy core import gates the legacy map even
        // when stale mesh files remain.
        std::fs::create_dir_all(root.join("mesh3d")).unwrap();
        std::fs::write(root.join("mesh3d/index.json"), "{}").unwrap();
        assert!(available(&root).iter().any(|s| s.id == "legacy"));
        crate::import_failures::mark(&root, "terrain", "boom").unwrap();
        assert!(!available(&root).iter().any(|s| s.id == "legacy"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn table_columns_split_source_and_detail() {
        for option in options() {
            assert_eq!(
                format!("{} – {}", source_label(&option), detail_label(&option)),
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
        let (saved, estimate) = size_lines(crate::game_profile::Game::Subnautica, &option, &none);
        assert_eq!(saved, None, "nothing imported shows no 0 B");
        assert!(estimate.unwrap().contains("min, "));
        let mesh_only = Status {
            mesh_ready: true,
            bytes: 2048,
            ..Default::default()
        };
        let (saved, estimate) =
            size_lines(crate::game_profile::Game::Subnautica, &option, &mesh_only);
        assert_eq!(saved.as_deref(), Some("2.0 KB"));
        let textures_estimate = estimate.unwrap();
        let both_estimate =
            missing_estimate(crate::game_profile::Game::Subnautica, &option, &none).unwrap();
        let textures_only =
            missing_estimate(crate::game_profile::Game::Subnautica, &option, &mesh_only).unwrap();
        assert!(textures_only.0 < both_estimate.0 && textures_only.1 < both_estimate.1);
        assert!(textures_estimate.contains("min, "));
        let done = Status {
            mesh_ready: true,
            textures_ready: true,
            bytes: 4096,
            ..Default::default()
        };
        let (saved, estimate) = size_lines(crate::game_profile::Game::Subnautica, &option, &done);
        assert_eq!(saved.as_deref(), Some("4.0 KB"));
        assert_eq!(estimate, None, "finished import shows no estimate");
    }
    #[test]
    fn default_selection_prefers_stored_then_default_import() {
        let status = |id: &str| Status {
            id: id.into(),
            ..Default::default()
        };
        let available = vec![status("legacy"), status("full-1m"), status("mini2-2m")];
        assert_eq!(default_selected(&available, None), "full-1m");
        assert_eq!(
            default_selected(&available, Some("mini2-2m")),
            "mini2-2m",
            "a stored choice is respected"
        );
        assert_eq!(
            default_selected(&available, Some("legacy")),
            "full-1m",
            "stored legacy selection migrates to the default import"
        );
        assert_eq!(
            default_selected(&[status("legacy"), status("mini2-2m")], Some("legacy")),
            "mini2-2m",
            "without the default, the first imported map is selected"
        );
        assert_eq!(
            default_selected(&available[..1], None),
            "legacy",
            "no map imports keeps the internal core fallback"
        );
    }
    #[test]
    fn table_layout_never_exceeds_available_width() {
        for available in [320.0, 360.0, 440.0, 520.0, 640.0, 900.0] {
            let layout = table_layout(available, 76.0, 46.0, 72.0, 64.0, 82.0, 8.0);
            assert!(
                layout.total() <= available + 0.01,
                "{available}: total {}",
                layout.total()
            );
            assert!(layout.size >= 40.0, "{available}: size {}", layout.size);
        }
        assert!(table_layout(440.0, 76.0, 46.0, 72.0, 64.0, 82.0, 8.0).stack_buttons);
        assert!(!table_layout(900.0, 76.0, 46.0, 72.0, 64.0, 82.0, 8.0).stack_buttons);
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
