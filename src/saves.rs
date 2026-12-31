//! Read-only snapshots; no save content is written to disk by Atlas.
//!
//! `Saves` owns the selected folder and latest in-memory snapshot. Parsing runs on a worker
//! because a slot contains multiple binary records; the UI thread only polls for the result.
//! Other tabs consume the shared snapshot and never open save files themselves.
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui;
use serde_json::Value;
use std::{
    sync::{Arc, mpsc},
    time::SystemTime,
};

/// Snapshot stdout cap. Snapshot v3 (structures, signals,
/// free placements) pushed a large real save past the old
/// 64 MiB cap, truncating the JSON mid-value; the reader is
/// Atlas's own embedded script over a local save, so the cap
/// is a runaway guard, not a data limit.
const MAX_SNAPSHOT_BYTES: usize = 512 * 1024 * 1024;

/// State for the Saves tab. A failed refresh deliberately preserves `snapshot`.
#[derive(Default)]
pub struct Saves {
    pub snapshot: Option<Arc<Value>>,
    folder: String,
    search: String,
    error: Option<String>,
    receiver: Option<mpsc::Receiver<Result<Value, String>>>,
    loaded: Option<SystemTime>,
    picker: Option<mpsc::Receiver<Result<Option<String>, String>>>,
    sections_open: std::collections::BTreeSet<String>,
    /// Detected saves for `detected_game`; `None` until the Saves
    /// tab first opens (or the game switches) and scans.
    detected: Option<Vec<DetectedSave>>,
    detected_game: Option<crate::game_profile::Game>,
}

/// One save folder found under the game install's
/// `SNAppData/SavedGames`, described from `gameinfo.json` only.
/// Nothing else in the slot is read until the save is loaded.
struct DetectedSave {
    name: String,
    folder: std::path::PathBuf,
    modified: SystemTime,
    play_time: Option<u64>,
    mode: Option<&'static str>,
    corrupted: bool,
}

/// `SaveLoadManager.GameInfo.gameMode` values, in the game's
/// `GameMode` enum order. `None` (4) and anything unknown have
/// no label.
fn game_mode_label(value: &Value) -> Option<&'static str> {
    if let Some(name) = value.as_str() {
        return match name {
            "Survival" => Some("Survival"),
            "Freedom" => Some("Freedom"),
            "Hardcore" => Some("Hardcore"),
            "Creative" => Some("Creative"),
            _ => None,
        };
    }
    match value.as_u64()? {
        0 => Some("Survival"),
        1 => Some("Freedom"),
        2 => Some("Hardcore"),
        3 => Some("Creative"),
        _ => None,
    }
}

/// The install's `SNAppData/SavedGames` folder, if it exists.
/// The game builds it from the parent of its data folder
/// (`PlatformServicesSteam`/`PlatformServicesNull`), which is
/// the install root on Windows and inside the `.app` bundle
/// layout on macOS, so ancestors of the normalized data folder
/// are checked and only an existing folder is used. No other
/// location is guessed.
fn install_saves_folder(game: crate::game_profile::Game) -> Option<std::path::PathBuf> {
    let install = crate::setup::existing_game_folder(game);
    if install.trim().is_empty() {
        return None;
    }
    let data = crate::setup::normalize_game_for(game, std::path::Path::new(&install)).ok()?;
    data.ancestors()
        .take(5)
        .map(|ancestor| ancestor.join("SNAppData").join("SavedGames"))
        .find(|candidate| candidate.is_dir())
}

/// Epic and Discord builds save under Unity's
/// `persistentDataPath` instead (`PlatformServicesEpic`/
/// `PlatformServicesDiscord`): `<persistent>/Subnautica/
/// SavedGames`, Below Zero `SubnauticaZero/SavedGames`.
/// `persistentDataPath` is `<base>/Unknown Worlds/<product>`,
/// and the product folder name has changed across builds
/// (Below Zero migrates saves out of `Subnautica_ Below Zero`),
/// so every product folder under `Unknown Worlds` holding the
/// game's leaf is checked and only existing folders are used.
fn persistent_saves_folders(
    base: &std::path::Path,
    game: crate::game_profile::Game,
) -> Vec<std::path::PathBuf> {
    let leaf = match game {
        crate::game_profile::Game::Subnautica => "Subnautica",
        crate::game_profile::Game::BelowZero => "SubnauticaZero",
    };
    let company = base.join("Unknown Worlds");
    let Ok(products) = std::fs::read_dir(&company) else {
        return Vec::new();
    };
    let mut folders: Vec<std::path::PathBuf> = products
        .flatten()
        .map(|product| product.path().join(leaf).join("SavedGames"))
        .filter(|candidate| candidate.is_dir())
        .collect();
    folders.sort();
    folders
}

/// Unity `persistentDataPath` bases for this OS, before the
/// `Unknown Worlds/<product>` suffix.
fn persistent_data_bases() -> Vec<std::path::PathBuf> {
    let mut bases = Vec::new();
    if cfg!(target_os = "windows") {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            bases.push(
                std::path::PathBuf::from(profile)
                    .join("AppData")
                    .join("LocalLow"),
            );
        }
    } else if let Some(home) = std::env::var_os("HOME") {
        let home = std::path::PathBuf::from(home);
        if cfg!(target_os = "macos") {
            bases.push(home.join("Library").join("Application Support"));
        } else {
            bases.push(home.join(".config").join("unity3d"));
        }
    }
    bases
}

/// Every existing `SavedGames` folder for the game: the
/// install's `SNAppData` (Steam/standalone) plus Epic/Discord
/// persistent-data locations, deduplicated.
fn detected_saves_folders(game: crate::game_profile::Game) -> Vec<std::path::PathBuf> {
    let mut folders: Vec<std::path::PathBuf> = install_saves_folder(game).into_iter().collect();
    for base in persistent_data_bases() {
        folders.extend(persistent_saves_folders(&base, game));
    }
    let mut seen = std::collections::HashSet::new();
    folders.retain(|folder| {
        let key = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.clone());
        seen.insert(key)
    });
    folders
}

/// Merge scans from every location: same slot folder reached
/// twice appears once, newest modified first overall.
fn merge_detected_saves(scans: Vec<Vec<DetectedSave>>) -> Vec<DetectedSave> {
    let mut seen = std::collections::HashSet::new();
    let mut saves: Vec<DetectedSave> = scans
        .into_iter()
        .flatten()
        .filter(|save| {
            let key = std::fs::canonicalize(&save.folder).unwrap_or_else(|_| save.folder.clone());
            seen.insert(key)
        })
        .collect();
    saves.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.name.cmp(&b.name))
    });
    saves.truncate(200);
    saves
}

/// Scan one `SavedGames` folder: immediate subfolders holding a
/// `gameinfo.json`, newest modified first, as the game's own
/// load list orders them. Only `gameinfo.json` is read.
fn scan_detected_saves(folder: &std::path::Path) -> Vec<DetectedSave> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut saves: Vec<DetectedSave> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| {
            let path = entry.path();
            let info_path = path.join("gameinfo.json");
            let info_meta = std::fs::metadata(&info_path).ok()?;
            if !info_meta.is_file() || info_meta.len() > 1024 * 1024 {
                return None;
            }
            let modified = info_meta
                .modified()
                .ok()
                .or_else(|| entry.metadata().ok().and_then(|meta| meta.modified().ok()))
                .unwrap_or(SystemTime::UNIX_EPOCH);
            // The game writes gameinfo.json through a .NET
            // StreamWriter with Encoding.UTF8, which prefixes a
            // UTF-8 BOM that serde_json rejects; strip it (the
            // save reader decodes utf-8-sig for the same reason).
            let info = std::fs::read(&info_path).ok().and_then(|bytes| {
                let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
                serde_json::from_slice::<Value>(bytes).ok()
            });
            Some(DetectedSave {
                name: entry.file_name().to_string_lossy().into_owned(),
                folder: path,
                modified,
                play_time: info.as_ref().and_then(|info| {
                    info["gameTime"]
                        .as_u64()
                        .or_else(|| info["gameTime"].as_f64().map(|t| t.max(0.0) as u64))
                }),
                mode: info
                    .as_ref()
                    .and_then(|info| game_mode_label(&info["gameMode"])),
                corrupted: info
                    .as_ref()
                    .is_some_and(|info| info["corrupted"].as_bool() == Some(true)),
            })
        })
        .take(200)
        .collect();
    saves.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.name.cmp(&b.name))
    });
    saves
}
impl Saves {
    /// Start a single background read. The Python source is embedded in the app binary,
    /// and the selected path is passed as an argument rather than interpolated as code.
    // Decode on a worker; a failed refresh must leave the previous usable snapshot in place.
    fn read(&mut self, ctx: &egui::Context) {
        let folder = self.folder.clone();
        self.error = None;
        // Capture game and roots at read start: switching game
        // mid-read must not retag or re-root this snapshot.
        let game = crate::game_profile::active();
        let data_root = crate::storage::data_dir_for(game);
        let root = crate::setup::app_dir();
        self.receiver = Some(crate::worker::spawn(ctx.clone(), move || {
            let script = format!(
                "{}\n{}",
                include_str!("../tools/save_base_plans.py"),
                include_str!("../tools/read_save.py")
            );

            (|| -> Result<Value, String> {
                let python = crate::setup::local_python()?;
                let mut command = crate::process::command(python);
                crate::setup::pin_root_env(&mut command, &root, game.id());
                command.args([
                    "-",
                    "--save",
                    &folder,
                    "--data",
                    &data_root.to_string_lossy(),
                ]);
                // Bounded retention and a hard timeout: a crafted save
                // must not make the reader buffer output forever.
                let output = crate::process::output_capped_with_input(
                    &mut command,
                    Some(script.into_bytes()),
                    std::time::Duration::from_secs(120),
                    MAX_SNAPSHOT_BYTES,
                    1024 * 1024,
                )
                .map_err(|e| format!("Cannot run the save reader: {e}"))?;
                if output.status.success() {
                    let mut value: Value = serde_json::from_slice(&output.stdout).map_err(|e| {
                        if output.stdout.len() >= MAX_SNAPSHOT_BYTES {
                            format!(
                                "Save snapshot exceeds {} MiB; the save is too large for Atlas to load",
                                MAX_SNAPSHOT_BYTES / (1024 * 1024)
                            )
                        } else {
                            format!("Invalid snapshot: {e}")
                        }
                    })?;
                    let object = value
                        .as_object_mut()
                        .ok_or_else(|| "Invalid snapshot: not an object".to_owned())?;
                    object.insert("game_id".into(), Value::String(game.id().into()));
                    Ok(value)
                } else {
                    Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
                }
            })()
        }));
    }
    /// Collect a completed worker result without blocking the UI event loop.
    pub fn poll(&mut self) {
        let result = crate::worker::poll(&mut self.receiver)
            .map(|result| result.map_err(str::to_owned).and_then(|r| r));
        if let Some(result) = result {
            self.receiver = None;
            match result {
                Ok(value) => {
                    self.snapshot = Some(Arc::new(value));
                    self.loaded = Some(SystemTime::now());
                }
                Err(error) => self.error = Some(error),
            }
        }
    }
    /// Snapshot only when it belongs to the active game. Untagged
    /// legacy snapshots are not applied either: their game is
    /// unknown, so applying them after a switch could cross games.
    pub fn snapshot_for_active(&self) -> Option<Arc<Value>> {
        self.snapshot
            .clone()
            .filter(|save| snapshot_game(save) == Some(crate::game_profile::active()))
    }
    /// Refresh the active snapshot, even if the path field contains an unsubmitted edit.
    pub fn refresh(&mut self, ctx: &egui::Context) {
        if self.receiver.is_some() {
            return;
        }
        if let Some(folder) = self
            .snapshot
            .as_ref()
            .and_then(|save| save["folder"].as_str())
        {
            self.folder = folder.to_owned();
            self.read(ctx);
        }
    }
    /// Save snapshot controls for the shared map toolbar row.
    pub fn map_toolbar_contents(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(save) = &self.snapshot else {
            return false;
        };
        let refresh;
        let manage;
        {
            let folder = save["folder"].as_str().unwrap_or_default();
            let name = std::path::Path::new(folder)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            ui.label(egui::RichText::new(format!("Save: {name}")).small())
                .hover_text_once(folder);
            if coverage_partial(save) {
                ui.colored_label(crate::ui_polish::GOLD(), "Partial Read").hover_text_once("Some records or positions could not be read. Open Save details for counts.");
            }
            if self.error.is_some() {
                ui.colored_label(crate::ui_polish::GOLD(), "Previous Save, Refresh Failed");
            } else if self.receiver.is_some() {
                crate::ui_polish::loading_row(ui, "Refreshing…");
            } else if let Some(age) = self.loaded.and_then(|time| time.elapsed().ok()) {
                ui.label(
                    egui::RichText::new(format!(
                        "Read {} ago",
                        crate::format::duration_short(age.as_secs_f64())
                    ))
                    .small()
                    .weak(),
                );
            }
            let refresh_button =
                ui.add_enabled(self.receiver.is_none(), egui::Button::new("Refresh Save"));
            if self.receiver.is_some() {
                refresh_button
                    .clone()
                    .disabled_hover_text_once("Already reading the save…");
            }
            refresh = refresh_button.clicked();
            manage = ui.button("Save Details").clicked();
        }
        if refresh {
            self.refresh(ui.ctx());
        }
        manage
    }
    /// Rescan the active game's detected saves.
    fn refresh_detected(&mut self) {
        let game = crate::game_profile::active();
        self.detected = Some(merge_detected_saves(
            detected_saves_folders(game)
                .iter()
                .map(|folder| scan_detected_saves(folder))
                .collect(),
        ));
        self.detected_game = Some(game);
    }
    /// Draw save selection and progress. Object locations and condition live on the map.
    pub fn ui(&mut self, ctx: &egui::Context) {
        if self.detected.is_none() || self.detected_game != Some(crate::game_profile::active()) {
            self.refresh_detected();
        }
        if let Some(result) = crate::worker::poll(&mut self.picker) {
            match result.map_err(str::to_owned).and_then(|r| r) {
                Ok(Some(path)) => {
                    self.folder = path;
                    self.read(ctx);
                }
                Ok(None) => {}
                Err(error) => self.error = Some(error),
            }
        }
        if self.picker.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        egui::CentralPanel::default().show(ctx, |ui| {
          crate::ui_polish::reading_column(ui, |ui| {
           crate::ui_polish::central_scroll(ui, "saves-page-scroll", |ui| {
            crate::ui_polish::page_header(ui, "Saves");
            ui.label("Read-Only Saves").hover_text_once(
                "Choose your save folder. Saves are read-only; refresh after saving in-game.",
            );
            ui.add_enabled_ui(self.receiver.is_none() && self.picker.is_none(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let reserved = crate::ui_polish::button_width(ui, "Choose Save…")
                        + crate::ui_polish::button_width(ui, "Load and Refresh")
                        + crate::ui_polish::button_width(ui, "Unload")
                        + ui.spacing().item_spacing.x * 3.0;
                    crate::ui_polish::path_field(ui, &mut self.folder, reserved, None);
                    if ui.button("Choose Save…").clicked() {
                        self.picker = Some(crate::dialogs::spawn(
                            crate::dialogs::Kind::SaveFolder,
                            ctx.clone(),
                        ));
                    }
                    let load = ui.add_enabled(!self.folder.is_empty(), egui::Button::new("Load and Refresh")); if self.folder.is_empty() { load.disabled_hover_text_once("Choose a save folder first."); } else if load.clicked() { self.read(ctx); }
                    if ui.button("Unload").clicked() { self.snapshot = None; self.loaded = None; self.error = None; }
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.strong("Detected Saves");
                if ui.button("Refresh Save List").clicked() {
                    self.refresh_detected();
                }
            });
            let mut load_detected: Option<String> = None;
            let mut select_detected: Option<String> = None;
            if let Some(detected) = &self.detected {
                if detected.is_empty() {
                    ui.weak("No saves detected.");
                }
                for save in detected {
                    let selected = self.folder == save.folder.to_string_lossy();
                    let enabled = self.receiver.is_none() && self.picker.is_none();
                    let fill = if selected {
                        crate::ui_polish::SELECTED_FILL()
                    } else {
                        crate::ui_polish::CARD_FILL()
                    };
                    let frame = egui::Frame::new()
                        .fill(fill)
                        .stroke(egui::Stroke::new(1_f32, crate::ui_polish::CARD_STROKE()))
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .corner_radius(6)
                        .show(ui, |ui| {
                            ui.set_width((ui.available_width() - 20.0).max(0.0));
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.strong(&save.name);
                                    let load_clicked = ui
                                        .with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.add_enabled(enabled, egui::Button::new("Load"))
                                                    .clicked()
                                            },
                                        )
                                        .inner;
                                    if load_clicked {
                                        ui.data_mut(|data| {
                                            data.insert_temp(
                                                egui::Id::new("detected-save-load"),
                                                save.folder.to_string_lossy().into_owned(),
                                            )
                                        });
                                    }
                                    if let Some(mode) = save.mode {
                                        crate::ui_polish::badge(
                                            ui,
                                            mode,
                                            crate::ui_polish::MUTED(),
                                        );
                                    }
                                    if let Some(play_time) = save.play_time {
                                        crate::ui_polish::badge(
                                            ui,
                                            &crate::format::duration_short(play_time as f64),
                                            crate::ui_polish::MUTED(),
                                        );
                                    }
                                    if save.corrupted {
                                        crate::ui_polish::badge(
                                            ui,
                                            "Corrupted",
                                            crate::ui_polish::GOLD(),
                                        );
                                    }
                                });
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(save.folder.display().to_string())
                                            .weak(),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Wrap)
                                    .selectable(false),
                                );
                            });
                        });
                    ui.add_space(6.0);
                    if let Some(folder) = ui.data_mut(|data| {
                        data.remove_temp::<String>(egui::Id::new("detected-save-load"))
                    }) {
                        load_detected = Some(folder);
                    } else if enabled && frame.response.interact(egui::Sense::click()).clicked() {
                        select_detected = Some(save.folder.to_string_lossy().into_owned());
                    }
                }
            }
            if let Some(folder) = select_detected {
                self.folder = folder;
            }
            if let Some(folder) = load_detected {
                self.folder = folder;
                self.read(ctx);
            }
            if self.receiver.is_some() { crate::ui_polish::loading_row(ui, "Reading save…"); }
            if let Some(error) = &self.error {
                crate::ui_polish::error_label(ui, error);
                if self.snapshot.is_some() { ui.label("Showing the previous save; refresh failed."); }
            }
            let Some(save) = &self.snapshot else {
                return;
            };
            ui.label(save["folder"].as_str().unwrap_or_default());
            if let Some(game) = snapshot_game(save) {
                ui.weak(format!("Read for {}", game.label()));
                if game != crate::game_profile::active() {
                    ui.colored_label(
                        crate::ui_polish::GOLD(),
                        "This save was read for the other game and is not applied to this game's tabs. Switch game or load a save for this game.",
                    );
                }
            }
            if let Some(age) = self.loaded.and_then(|t| t.elapsed().ok()) {
                ui.weak(format!(
                    "Save loaded {} ago",
                    crate::format::duration_seconds(age.as_secs_f64())
                ));
            }
            let time = save["game_info"]["gameTime"].as_u64().unwrap_or(0);
            ui.label(format!(
                "Play Time: {}, Game Build {}",
                crate::format::duration_short(time as f64),
                save["game_info"]["changeSet"]
            ));
            coverage_ui(ui, save);
            ui.separator();
            crate::ui_polish::search_field(ui, &mut self.search, "Search saved progress…");
            let query = crate::ui_polish::normalised_query(&self.search);
            let searching = !query.is_empty();
            // Precompute labels so match counts and search force-open
            // know which sections contain matches. Sections use an
            // open-set: searching forces matching sections open without
            // touching the set, so clearing restores them exactly.
            let sections: Vec<(&str, &str, Vec<SaveRow>)> = [
                ("encyclopedia", "Discovered Encyclopedia"),
                ("pda_log", "Recorded PDA Messages"),
                ("pending_radio", "Queued Radio Messages"),
                ("scheduled", "Scheduled Goals"),
                ("completed_goals", "Completed Goals"),
                ("scanned_tech", "Completed Scans"),
                ("partial_scans", "Partial Scans"),
                ("known_tech", "Additional Unlocked Technology"),
                ("analyzed_tech", "Analysed Technology"),
            ]
            .into_iter()
            .map(|(key, title)| {
                let values = save[key].as_array().map(Vec::as_slice).unwrap_or_default();
                let rows = values.iter().map(|value| save_row(save, key, value)).collect();
                (key, title, rows)
            })
            .collect();
            let matching = |rows: &[SaveRow]| {
                rows.iter()
                    .filter(|row| row.search.contains(&query))
                    .count()
            };
            let total: usize = sections.iter().map(|(_, _, rows)| rows.len()).sum();
            let shown: usize = sections.iter().map(|(_, _, rows)| matching(rows)).sum();
            ui.weak(format!(
                "{} of {} Records, in Save Order",
                crate::format::grouped(shown),
                crate::format::grouped(total)
            ));
            let mut expand_all = None;
            crate::ui_polish::expand_collapse_all(ui, &mut expand_all);
            if let Some(open) = expand_all {
                if open {
                    self.sections_open
                        .extend(sections.iter().map(|(key, _, _)| key.to_string()));
                } else {
                    self.sections_open.clear();
                }
            }
            {
                for (key, title, rows) in &sections {
                    let matches = matching(rows);
                    if searching && matches == 0 {
                        continue;
                    }
                    let open = searching || self.sections_open.contains(*key);
                    let (_, header_clicked) = crate::ui_polish::collapsing_section_state(
                        ui,
                        &format!("save-{key}"),
                        &format!("{title} ({})", rows.len()),
                        false,
                        Some(open),
                        |ui| {
                            for row in rows {
                                if row.search.contains(&query) {
                                    row.ui(ui);
                                }
                            }
                        },
                    );
                    if header_clicked && !searching {
                        if open {
                            self.sections_open.remove(*key);
                        } else {
                            self.sections_open.insert(key.to_string());
                        }
                    }
                }
            }
           });
          });
        });
    }
}
/// One formatted save-progress row: imported display name first, raw
/// internal identity as a secondary badge, never raw JSON.
struct SaveRow {
    label: String,
    badges: Vec<(String, egui::Color32)>,
    search: String,
    partial: Option<PartialScan>,
}
struct PartialScan {
    fraction: Option<f32>,
    status: String,
}
impl SaveRow {
    fn ui(&self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(&self.label);
            for (text, color) in &self.badges {
                crate::ui_polish::badge(ui, text, *color);
            }
        });
        if let Some(partial) = &self.partial {
            crate::ui_polish::bar_row(
                ui,
                None,
                partial.fraction,
                &partial.status,
                crate::ui_polish::standard_bar_height(ui),
            );
        }
    }
}
fn tech_row(save: &Value, id: u64) -> SaveRow {
    let label = &save["tech_labels"][id.to_string()];
    let tech = label["tech"].as_str();
    let name = label["name"].as_str();
    let (text, badge) = match (name, tech) {
        (Some(name), Some(tech)) if crate::identifiers::prefer_ids() => (
            format!("{tech} [{id}]"),
            (name != tech).then(|| name.to_owned()),
        ),
        (Some(name), Some(tech)) => (name.to_owned(), Some(format!("{tech} [{id}]"))),
        _ => (
            format!("Unknown Technology – {id}"),
            Some("Unresolved".into()),
        ),
    };
    let search = format!("{text} {} {id}", tech.unwrap_or_default()).to_lowercase();
    SaveRow {
        label: text,
        badges: badge
            .into_iter()
            .map(|badge| (badge, crate::ui_polish::MUTED()))
            .collect(),
        search,
        partial: None,
    }
}
fn entry_row(save: &Value, key: &str) -> SaveRow {
    let title = save["entry_labels"][key].as_str();
    let (text, badge) = match title {
        Some(title) if crate::identifiers::prefer_ids() => {
            (key.to_owned(), (title != key).then(|| title.to_owned()))
        }
        Some(title) => (title.to_owned(), (title != key).then(|| key.to_owned())),
        None => (key.to_owned(), Some("Unresolved".into())),
    };
    let search = format!("{text} {key}").to_lowercase();
    SaveRow {
        label: text,
        badges: badge
            .into_iter()
            .map(|badge| (badge, crate::ui_polish::MUTED()))
            .collect(),
        search,
        partial: None,
    }
}
fn partial_row(save: &Value, value: &Value) -> SaveRow {
    let id = value["tech"].as_u64().unwrap_or_default();
    let mut row = tech_row(save, id);
    let unlocked = value["unlocked"].as_u64().unwrap_or_default();
    let required = save["tech_labels"][id.to_string()]["required"]
        .as_u64()
        .filter(|required| *required > 0);
    let target = save["tech_labels"][id.to_string()]["target"].as_str();
    let known = save["known_tech"].as_array().is_some_and(|known| {
        known.iter().any(|known| {
            known.as_u64() == Some(id)
                || target.is_some_and(|target| {
                    save["tech_labels"].as_object().is_some_and(|labels| {
                        labels.iter().any(|(known_id, label)| {
                            label["tech"].as_str() == Some(target)
                                && known
                                    .as_u64()
                                    .is_some_and(|known| known.to_string() == *known_id)
                        })
                    })
                })
        })
    });
    let is_unlocked = known || required.is_some_and(|required| unlocked >= required);
    row.badges.push((
        if is_unlocked { "Unlocked" } else { "Locked" }.to_owned(),
        if is_unlocked {
            crate::ui_polish::GREEN()
        } else {
            crate::ui_polish::GOLD()
        },
    ));
    // `progress` is the current scan's completion fraction and
    // `unlocked` is the count of completed scans toward the route's
    // required count, matching the Blueprints progress bar.
    let progress = value["progress"].as_f64().unwrap_or_default();
    let (fraction, status) = if (0.0..=1.0).contains(&progress) {
        let scans = match required {
            Some(required) => format!("{unlocked} of {required} Scans"),
            None => format!("{unlocked} Scanned"),
        };
        (
            Some(progress as f32),
            format!("{}%, {scans}", (progress * 100.0).round() as u64),
        )
    } else {
        (None, format!("Progress {progress}, {unlocked} Scanned"))
    };
    row.search.push_str(&format!(
        " {status} {}",
        if is_unlocked { "unlocked" } else { "locked" }
    ));
    row.partial = Some(PartialScan { fraction, status });
    row
}
fn save_row(save: &Value, key: &str, value: &Value) -> SaveRow {
    match key {
        "scanned_tech" | "known_tech" | "analyzed_tech" => {
            tech_row(save, value.as_u64().unwrap_or_default())
        }
        "partial_scans" => partial_row(save, value),
        "scheduled" => {
            let goal = value["goal"].as_str().unwrap_or_default();
            let mut row = entry_row(save, goal);
            let remaining = value["time"].as_f64().unwrap_or_default()
                - save["world_time"].as_f64().unwrap_or_default();
            row.badges.push((
                format!(
                    "{} From Save Time",
                    crate::format::duration_seconds(remaining.max(0.))
                ),
                crate::ui_polish::MUTED(),
            ));
            row
        }
        _ => entry_row(save, value.as_str().unwrap_or_default()),
    }
}
pub fn contains(save: &Value, key: &str, id: &str) -> bool {
    save[key].as_array().is_some_and(|values| {
        values
            .iter()
            .any(|v| v.as_str().is_some_and(|v| v.eq_ignore_ascii_case(id)))
    })
}
/// Time remaining on the saved world clock; does not advance with real time.
pub fn scheduled_remaining(save: &Value, id: &str) -> Option<f64> {
    let now = save["world_time"].as_f64()?;
    save["scheduled"].as_array()?.iter().find_map(|goal| {
        goal["goal"]
            .as_str()
            .filter(|goal_id| goal_id.eq_ignore_ascii_case(id))
            .and_then(|_| goal["time"].as_f64())
            .map(|time| (time - now).max(0.0))
    })
}
/// A queued radio goal is not evidence that the message was played.
pub fn event_status(save: &Value, id: &str) -> &'static str {
    if id.starts_with("world:") {
        return "Not Tracked";
    }
    if contains(save, "pending_radio", id) {
        "Queued on Radio"
    } else if contains(save, "completed_goals", &format!("OnPlay{id}")) {
        "Played"
    } else if contains(save, "pda_log", id) {
        "Recorded in PDA"
    } else if contains(save, "completed_goals", id) {
        "Goal Completed"
    } else if save["scheduled"].as_array().is_some_and(|v| {
        v.iter().any(|g| {
            g["goal"]
                .as_str()
                .is_some_and(|v| v.eq_ignore_ascii_case(id))
        })
    }) {
        "Scheduled"
    } else {
        "Not Recorded in This Save"
    }
}
fn cells_cache_coverage_note(coverage: &Value) -> Option<String> {
    let columns: Vec<String> = coverage["cells_cache_missing_batch_columns"]
        .as_array()?
        .iter()
        .filter_map(Value::as_u64)
        .map(|column| column.to_string())
        .collect();
    if columns.is_empty() {
        return None;
    }
    let noun = if columns.len() == 1 {
        "batch column"
    } else {
        "batch columns"
    };
    Some(format!(
        "CellsCache is missing {noun} {}; loaded-object map will have blank bands.",
        columns.join(", ")
    ))
}

/// Game this snapshot was read for, if tagged.
pub fn snapshot_game(save: &Value) -> Option<crate::game_profile::Game> {
    save["game_id"]
        .as_str()
        .and_then(|id| crate::game_profile::Game::from_id(id).ok())
}

/// True when coverage is anything less than a complete read:
/// partial flag, skipped/unresolved records, warnings, missing
/// CellsCache columns, or unavailable base plans.
pub fn coverage_partial(save: &Value) -> bool {
    let coverage = &save["coverage"];
    coverage["partial"].as_bool() == Some(true)
        || coverage["skipped_records"].as_u64().unwrap_or_default() > 0
        || coverage["unresolved_positions"]
            .as_u64()
            .unwrap_or_default()
            > 0
        || coverage["warnings"]
            .as_array()
            .is_some_and(|warnings| !warnings.is_empty())
        || cells_cache_coverage_note(coverage).is_some()
        || coverage["duplicate_records"].as_u64().unwrap_or_default() > 0
        // base_plans_available is a top-level snapshot field, not
        // part of coverage; checking coverage alone never tripped.
        || save["base_plans_available"].as_bool() == Some(false)
        || coverage["base_plans_available"].as_bool() == Some(false)
}

/// Coverage is part of the snapshot, rather than an assumption based on reader success.
pub fn coverage_ui(ui: &mut egui::Ui, save: &Value) {
    let Some(coverage) = save.get("coverage") else {
        ui.weak("Refresh this save to check read coverage.");
        return;
    };
    let skipped = coverage["skipped_records"].as_u64().unwrap_or_default();
    let unresolved = coverage["unresolved_positions"]
        .as_u64()
        .unwrap_or_default();
    if coverage_partial(save) {
        ui.colored_label(
            crate::ui_polish::GOLD(),
            format!(
                "Partial Read: {} Skipped, {} Unresolved Positions",
                crate::format::plural(skipped, "record", "records"),
                crate::format::grouped(unresolved)
            ),
        );
    } else {
        ui.weak("All saved records read.");
    }
    if let Some(note) = cells_cache_coverage_note(coverage) {
        ui.colored_label(crate::ui_polish::GOLD(), note);
    }
    if let Some(warnings) = coverage["warnings"].as_array().filter(|w| !w.is_empty()) {
        crate::ui_polish::collapsing_header(ui, "Read Details").show(ui, |ui| {
            for warning in warnings {
                ui.label(warning.as_str().unwrap_or_default());
            }
        });
    }
}

/// Only explicit, game-extracted goal predicates can be evaluated from this save.
/// Location dwell times, previous inventory actions and alternate routes remain unknown.
pub fn condition_checks(save: &Value, condition: &str) -> Vec<(String, Option<bool>)> {
    let goals = condition
        .strip_prefix("All prerequisite story goals completed: ")
        .and_then(|body| {
            body.split_once('.')
                .map(|(goals, _)| goals.split(", ").map(str::to_owned).collect::<Vec<_>>())
        })
        .or_else(|| {
            condition
                .strip_prefix("Story goal completed: ")
                .and_then(|body| body.split_once('.').map(|(goal, _)| vec![goal.to_owned()]))
        })
        .or_else(|| {
            condition
                .strip_prefix("Listen to radio message ")
                .and_then(|body| {
                    body.split_once('.')
                        .map(|(goal, _)| vec![format!("OnPlay{goal}")])
                })
        });
    if let Some(goals) = goals {
        return goals
            .into_iter()
            .map(|goal| {
                let met = save["completed_goals"]
                    .as_array()
                    .map(|_| contains(save, "completed_goals", &goal));
                (goal, met)
            })
            .collect();
    }
    vec![(condition.to_owned(), None)]
}
#[cfg(test)]
mod tests {
    #[test]
    fn cells_cache_note_names_missing_batch_columns() {
        assert_eq!(
            super::cells_cache_coverage_note(&serde_json::json!({
                "cells_cache_missing_batch_columns": [5, 11, 12, 13]
            })),
            Some(
                "CellsCache is missing batch columns 5, 11, 12, 13; loaded-object map will have blank bands."
                    .into()
            )
        );
        assert_eq!(
            super::cells_cache_coverage_note(&serde_json::json!({
                "cells_cache_missing_batch_columns": [5]
            })),
            Some(
                "CellsCache is missing batch column 5; loaded-object map will have blank bands."
                    .into()
            )
        );
        assert_eq!(
            super::cells_cache_coverage_note(&serde_json::json!({
                "cells_cache_missing_batch_columns": []
            })),
            None
        );
        assert_eq!(
            super::cells_cache_coverage_note(&serde_json::json!({})),
            None
        );
    }
    #[test]
    fn coverage_partial_reads_top_level_base_plan_flag() {
        assert!(super::coverage_partial(&serde_json::json!({
            "coverage": {"partial": false},
            "base_plans_available": false
        })));
        assert!(super::coverage_partial(&serde_json::json!({
            "coverage": {"partial": false, "duplicate_records": 1}
        })));
        assert!(!super::coverage_partial(&serde_json::json!({
            "coverage": {"partial": false},
            "base_plans_available": true
        })));
    }
    #[test]
    fn conditions_use_goal_evidence_and_preserve_unknowns() {
        let save = serde_json::json!({"completed_goals":["GoalA","OnPlayRadioA"]});
        let checks = super::condition_checks(
            &save,
            "All prerequisite story goals completed: GoalA, GoalB. Then schedule after 10 game-time seconds.",
        );
        assert_eq!(
            checks,
            vec![("GoalA".into(), Some(true)), ("GoalB".into(), Some(false))]
        );
        assert_eq!(
            super::condition_checks(&save, "Listen to radio message RadioA.")[0].1,
            Some(true)
        );
        assert_eq!(
            super::condition_checks(&save, "Remain in biome for 20 seconds.")[0].1,
            None
        );
        assert_eq!(
            super::condition_checks(&serde_json::json!({}), "Story goal completed: GoalA.")[0].1,
            None
        );
    }
    #[test]
    fn disconnected_reader_recovers_controls_and_keeps_the_last_snapshot() {
        let mut saves = super::Saves {
            snapshot: Some(std::sync::Arc::new(
                serde_json::json!({"folder":"previous"}),
            )),
            ..Default::default()
        };
        let (tx, rx) = std::sync::mpsc::channel();
        saves.receiver = Some(rx);
        drop(tx);
        saves.poll();
        assert!(saves.receiver.is_none());
        assert!(saves.error.is_some());
        assert_eq!(saves.snapshot.unwrap()["folder"], "previous");
    }
    #[test]
    fn failed_refresh_keeps_previous_snapshot() {
        let mut saves = super::Saves {
            snapshot: Some(std::sync::Arc::new(
                serde_json::json!({"folder":"previous"}),
            )),
            ..Default::default()
        };
        let (tx, rx) = std::sync::mpsc::channel();
        saves.receiver = Some(rx);
        tx.send(Err("Save changed while reading".into())).unwrap();
        saves.poll();
        assert_eq!(saves.snapshot.as_ref().unwrap()["folder"], "previous");
        assert!(saves.error.is_some());
        assert!(saves.receiver.is_none());
    }
    #[test]
    fn save_panel_keeps_player_condition_on_the_map() {
        let ctx = eframe::egui::Context::default();
        let mut saves = super::Saves {
            snapshot: Some(std::sync::Arc::new(
                serde_json::json!({"folder":"synthetic","condition":{"Health":75,"Water":40},"locations":[{"name":"Player","position":[1,2,3]}]}),
            )),
            ..Default::default()
        };
        let output = ctx.run(Default::default(), |ctx| {
            saves.ui(ctx);
        });
        let text = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                eframe::egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("Health"));
        assert!(!text.contains("Show on map"));
    }
    #[test]
    fn partial_scan_rows_resolve_name_progress_and_lock_state() {
        let save = serde_json::json!({
            "known_tech": [],
            "tech_labels": {"801": {"tech": "Fragment", "name": "Fragment", "required": 3, "target": "Part"}},
        });
        let row = super::partial_row(
            &save,
            &serde_json::json!({"progress": 0, "tech": 801, "unlocked": 0}),
        );
        assert_eq!(row.label, "Fragment");
        assert!(
            row.badges
                .iter()
                .any(|(badge, _)| badge == "Fragment [801]")
        );
        assert!(row.badges.iter().any(|(badge, _)| badge == "Locked"));
        let partial = row.partial.unwrap();
        assert_eq!(partial.fraction, Some(0.0));
        assert_eq!(partial.status, "0%, 0 of 3 Scans");
        assert!(!row.search.contains('{'));
        let unresolved = super::tech_row(&save, 999);
        assert_eq!(unresolved.label, "Unknown Technology – 999");
    }
    #[test]
    fn detected_saves_scan_reads_gameinfo_only_and_sorts_newest_first() {
        let root =
            std::env::temp_dir().join(format!("atlas-detected-saves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |slot: &str, info: &str| {
            let folder = root.join(slot);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("gameinfo.json"), info).unwrap();
        };
        // Real gameinfo.json carries a UTF-8 BOM (the game writes
        // it via a .NET StreamWriter with Encoding.UTF8).
        write(
            "slot0000",
            "\u{feff}{\"version\":2,\"gameTime\":3661,\"dateTicks\":638000000000000000,\"startTicks\":637000000000000000,\"changeSet\":83031,\"protoBufVersion\":13,\"session\":\"abc\",\"gameMode\":0,\"isFallback\":false,\"corrupted\":false}\n",
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(
            "slot0001",
            r#"{"gameTime": 120, "gameMode": 3, "corrupted": true}"#,
        );
        write("slot0002", "not json");
        std::fs::create_dir_all(root.join("not-a-save")).unwrap();
        std::fs::write(root.join("loose.txt"), "x").unwrap();

        let saves = super::scan_detected_saves(&root);
        let names: Vec<&str> = saves.iter().map(|save| save.name.as_str()).collect();
        assert_eq!(names.len(), 3);
        assert_eq!(names[2], "slot0000", "oldest save sorts last: {names:?}");
        let creative = saves.iter().find(|save| save.name == "slot0001").unwrap();
        assert_eq!(creative.mode, Some("Creative"));
        assert_eq!(creative.play_time, Some(120));
        assert!(creative.corrupted);
        let survival = saves.iter().find(|save| save.name == "slot0000").unwrap();
        assert_eq!(survival.mode, Some("Survival"));
        assert_eq!(survival.play_time, Some(3661));
        assert!(!survival.corrupted);
        let unreadable = saves.iter().find(|save| save.name == "slot0002").unwrap();
        assert_eq!(unreadable.mode, None);
        assert_eq!(unreadable.play_time, None);
        assert!(super::scan_detected_saves(&root.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn game_mode_labels_follow_the_game_enum_order() {
        for (value, label) in [
            (0, Some("Survival")),
            (1, Some("Freedom")),
            (2, Some("Hardcore")),
            (3, Some("Creative")),
            (4, None),
            (99, None),
        ] {
            assert_eq!(
                super::game_mode_label(&serde_json::json!(value)),
                label,
                "gameMode {value}"
            );
        }
        assert_eq!(super::game_mode_label(&serde_json::Value::Null), None);
    }
    #[test]
    fn persistent_saves_folders_cover_product_variants_and_merge_dedupes() {
        let root =
            std::env::temp_dir().join(format!("atlas-persistent-saves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let slot = |product: &str, leaf: &str, name: &str, info: &str| {
            let folder = root
                .join("Unknown Worlds")
                .join(product)
                .join(leaf)
                .join("SavedGames")
                .join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("gameinfo.json"), info).unwrap();
        };
        slot(
            "Subnautica_ Below Zero",
            "SubnauticaZero",
            "slot0000",
            r#"{"gameTime": 60, "gameMode": 1}"#,
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        slot(
            "Subnautica Below Zero",
            "SubnauticaZero",
            "slot0001",
            r#"{"gameTime": 120, "gameMode": 0}"#,
        );
        slot(
            "Subnautica",
            "Subnautica",
            "slot0009",
            r#"{"gameTime": 30, "gameMode": 3}"#,
        );

        let bz = super::persistent_saves_folders(&root, crate::game_profile::Game::BelowZero);
        assert_eq!(bz.len(), 2, "both BZ product folders: {bz:?}");
        let sn = super::persistent_saves_folders(&root, crate::game_profile::Game::Subnautica);
        assert_eq!(sn.len(), 1, "SN leaf only: {sn:?}");
        assert!(
            super::persistent_saves_folders(
                &root.join("missing"),
                crate::game_profile::Game::Subnautica
            )
            .is_empty()
        );

        // Same folder scanned twice merges to one row each,
        // newest first overall.
        let scans: Vec<Vec<super::DetectedSave>> = bz
            .iter()
            .chain(bz.iter())
            .map(|folder| super::scan_detected_saves(folder))
            .collect();
        let merged = super::merge_detected_saves(scans);
        let names: Vec<&str> = merged.iter().map(|save| save.name.as_str()).collect();
        assert_eq!(names, ["slot0001", "slot0000"]);
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn queued_radio_is_not_reported_as_played() {
        let save = serde_json::json!({"completed_goals":["RadioBounceBack"],"pending_radio":["RadioBounceBack"]});
        assert_eq!(
            super::event_status(&save, "radiobounceback"),
            "Queued on Radio"
        );
        assert_eq!(super::event_status(&save, "world:explosion"), "Not Tracked");
    }
}
