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
/// is a runaway guard, not a data limit. The parsed
/// `serde_json::Value` retained in memory is several times
/// the JSON size, so this cap is also the memory ceiling:
/// the reader trims default fields and caps saved-object
/// counts so real saves stay far below it, and an over-cap
/// snapshot is rejected before parsing, not after allocating
/// a partial value.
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
    /// Save-slot screenshots and imported PDA presence icons,
    /// decoded asynchronously off the UI frame.
    save_icons: crate::icon_cache::Cache,
    ping_icons: std::collections::BTreeMap<String, crate::save_map::PingIcon>,
    ping_stamp: Option<(std::path::PathBuf, Option<SystemTime>, u64)>,
    /// Set when a save load finishes successfully; the detected
    /// list collapses on the next Saves frame. Failed loads and
    /// manual expanding never set it.
    collapse_detected_pending: bool,
    /// Set when a save load finishes successfully; the app
    /// consumes it to turn Floor Plans and Show Interior on,
    /// overriding a persisted off. Held until the map exists.
    load_finished_pending: bool,
    /// Show the save snapshot controls in the Map toolbar.
    /// Default off, persisted in egui state.
    show_map_toolbar: bool,
    show_map_toolbar_loaded: bool,
}

/// One save folder found under the game install's
/// `SNAppData/SavedGames`, described from `gameinfo.json` only.
/// Nothing else in the slot is read until the save is loaded.
#[derive(Clone)]
struct DetectedSave {
    name: String,
    folder: std::path::PathBuf,
    modified: SystemTime,
    play_time: Option<u64>,
    mode: Option<&'static str>,
    /// Why Load is disabled, when the slot cannot be read for
    /// the active game (corrupted, damaged gameinfo, or a
    /// format Atlas does not read). Mirrors the game hiding
    /// Load for corrupted/invalid slots, plus the reader's
    /// exact-format requirement, so a card never looks
    /// loadable only to fail after clicking.
    load_block: Option<String>,
    /// Short status badge for `load_block` ("Corrupted",
    /// "Damaged", "Newer Version", "Unsupported Format").
    status_badge: Option<&'static str>,
    /// Folder name is not a game slot name (`slotNNNN`): a
    /// backup or extracted copy. Shown, still loadable when
    /// otherwise valid, but badged so it is not mistaken for
    /// a live slot.
    non_slot_folder: bool,
    /// `GameInfo.dateTicks`: .NET ticks in local time, stamped
    /// when the game wrote the slot.
    date_ticks: Option<i64>,
    cyclops_present: bool,
    seamoth_present: bool,
    exosuit_present: bool,
    rocket_present: bool,
    base_present: bool,
    /// Below Zero `GameInfo` presence fields; its load menu
    /// shows Seatruck/Snowfox/Exosuit/ALAN instead of the
    /// Subnautica vehicles.
    seatruck_present: bool,
    snowfox_present: bool,
    alan_in_head: bool,
    alan_in_body: bool,
    /// `screenshot.jpg` sits beside `gameinfo.json` in the slot.
    screenshot: bool,
}

/// Presence rows in the game's own load-menu order
/// (`SavedCyclops`, `SavedSeamoth`, `SavedExo`, `SavedRocket`),
/// plus Base last: the menu has no base icon, but `PingType.Base`
/// exists in both games, so the imported PDA icon is used when
/// the atlas has it. `(present, ping type, label)`.
fn presence(save: &DetectedSave) -> [(bool, &'static str, &'static str); 9] {
    [
        (save.cyclops_present, "Cyclops", "Cyclops"),
        (save.seamoth_present, "Seamoth", "Seamoth"),
        (save.exosuit_present, "Exosuit", "Prawn Suit"),
        (save.rocket_present, "Rocket", "Rocket"),
        // Below Zero: Seatruck/Snowfox have PingTypes; ALAN has
        // none, so it always falls back to a text badge.
        (save.seatruck_present, "SeatruckMainCabin", "Seatruck"),
        (save.snowfox_present, "Hoverbike", "Snowfox"),
        (save.alan_in_head, "", "ALAN in Head"),
        (save.alan_in_body, "", "ALAN in Body"),
        (save.base_present, "Base", "Base"),
    ]
}

/// Format `GameInfo.dateTicks` (100 ns ticks since year 1, local
/// time as written by `DateTime.Now.Ticks`) as a last-saved
/// label. No timezone conversion: the ticks already are the
/// wall-clock time on the machine that saved.
fn saved_date_label(date_ticks: i64) -> Option<String> {
    const TICKS_PER_SECOND: i64 = 10_000_000;
    if date_ticks <= 0 {
        return None;
    }
    let seconds = date_ticks / TICKS_PER_SECOND;
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm), shifted so
    // day 0 is 0001-01-01 rather than 1970-01-01.
    let z = days - 719_162 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    if !(2010..=2100).contains(&year) {
        return None;
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    Some(format!(
        "Saved {day} {} {year}, {:02}:{:02}",
        MONTHS[(month - 1) as usize],
        day_seconds / 3_600,
        day_seconds % 3_600 / 60
    ))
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

/// `(gameinfo version, protoBufVersion)` the current build of
/// each game writes (`SaveLoadManager.GameInfo`).
fn expected_save_format(game: crate::game_profile::Game) -> (u64, u64) {
    match game {
        crate::game_profile::Game::Subnautica => (2, 13),
        crate::game_profile::Game::BelowZero => (3, 5),
    }
}

/// Validate one detected slot's gameinfo for the active game.
/// Returns `(load_block, status_badge)`.
fn save_load_block(
    info: Option<&Value>,
    game: crate::game_profile::Game,
) -> (Option<String>, Option<&'static str>) {
    let Some(info) = info else {
        return (
            Some("Damaged save: gameinfo.json could not be read.".into()),
            Some("Damaged"),
        );
    };
    if info["corrupted"].as_bool() == Some(true) {
        return (
            Some("The game marks this save as corrupted.".into()),
            Some("Corrupted"),
        );
    }
    if info["isFallback"].as_bool() == Some(true) {
        return (
            Some("Damaged save: the game could not read its gameinfo.".into()),
            Some("Damaged"),
        );
    }
    let (expected_version, expected_proto) = expected_save_format(game);
    // Protobuf first: a Below Zero slot under Subnautica has a
    // higher gameinfo version but a lower protobuf version,
    // and must read as unsupported format, not newer version.
    match info["protoBufVersion"].as_u64() {
        Some(proto) if proto == expected_proto => {}
        Some(proto) if proto > expected_proto => {
            return (
                Some(format!(
                    "Save is from a newer game version (protobuf {proto}, Atlas reads {expected_proto} for this game)."
                )),
                Some("Newer Version"),
            );
        }
        Some(proto) => {
            return (
                Some(format!(
                    "Unsupported save format: protobuf {proto}, Atlas reads {expected_proto} for this game."
                )),
                Some("Unsupported Format"),
            );
        }
        None => {
            return (
                Some("Unsupported save format: no protobuf version recorded.".into()),
                Some("Unsupported Format"),
            );
        }
    }
    let version = info["version"].as_u64();
    if version.is_some_and(|version| version > expected_version) {
        return (
            Some(format!(
                "Save is from a newer game version (gameinfo version {}, Atlas reads {expected_version} for this game).",
                version.unwrap()
            )),
            Some("Newer Version"),
        );
    }
    (None, None)
}

fn is_slot_folder_name(name: &str) -> bool {
    name.len() == 8
        && name.starts_with("slot")
        && name[4..].bytes().all(|byte| byte.is_ascii_digit())
}

/// Sort key matching the game's load menu: `dateTicks`
/// descending. Slots with no readable date sort after dated
/// ones, by file mtime among themselves: `dateTicks` is
/// local wall-clock time, so converting an mtime to ticks
/// would mix timezones in one comparison.
fn detected_sort_key(save: &DetectedSave) -> (bool, i64) {
    if let Some(ticks) = save.date_ticks.filter(|ticks| *ticks > 0) {
        return (true, ticks);
    }
    let mtime = save
        .modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|elapsed| {
            elapsed.as_secs() as i64 * 10_000_000 + i64::from(elapsed.subsec_nanos() / 100)
        })
        .unwrap_or(0);
    (false, mtime)
}

fn sort_detected_saves(saves: &mut [DetectedSave]) {
    saves.sort_by(|a, b| {
        detected_sort_key(b)
            .cmp(&detected_sort_key(a))
            .then_with(|| a.name.cmp(&b.name))
    });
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

/// Every existing saves folder for the game: the install's
/// `SNAppData` (Steam/standalone), Epic/Discord persistent-data
/// locations and the Oculus `%AppData%\Subnautica` folder,
/// deduplicated.
fn detected_saves_folders(game: crate::game_profile::Game) -> Vec<std::path::PathBuf> {
    let mut folders: Vec<std::path::PathBuf> = install_saves_folder(game).into_iter().collect();
    for base in persistent_data_bases() {
        folders.extend(persistent_saves_folders(&base, game));
    }
    // Oculus builds save directly under
    // `%AppData%\Subnautica` (`PlatformServicesOculus`), with
    // slots as immediate subfolders, no SavedGames level.
    if cfg!(target_os = "windows")
        && game == crate::game_profile::Game::Subnautica
        && let Some(app_data) = std::env::var_os("APPDATA")
    {
        let folder = std::path::PathBuf::from(app_data).join("Subnautica");
        if folder.is_dir() {
            folders.push(folder);
        }
    }
    let mut seen = std::collections::HashSet::new();
    folders.retain(|folder| {
        let key = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.clone());
        seen.insert(key)
    });
    folders
}

/// Merge scans from every location: same slot folder reached
/// twice appears once, newest saved first overall.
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
    sort_detected_saves(&mut saves);
    saves
}

/// Scan one saves folder: immediate subfolders holding a
/// `gameinfo.json`, newest saved first (`dateTicks`, as the
/// game's own load list orders them). Only `gameinfo.json`
/// is read. The 200 cap applies after sorting, so it drops
/// the oldest slots, never arbitrary directory-order entries.
fn scan_detected_saves(
    folder: &std::path::Path,
    game: crate::game_profile::Game,
) -> Vec<DetectedSave> {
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
            let screenshot = path.join("screenshot.jpg").is_file();
            let name = entry.file_name().to_string_lossy().into_owned();
            let (load_block, status_badge) = save_load_block(info.as_ref(), game);
            Some(DetectedSave {
                non_slot_folder: !is_slot_folder_name(&name),
                load_block,
                status_badge,
                name,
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
                date_ticks: info.as_ref().and_then(|info| info["dateTicks"].as_i64()),
                cyclops_present: info
                    .as_ref()
                    .is_some_and(|info| info["cyclopsPresent"].as_bool() == Some(true)),
                seamoth_present: info
                    .as_ref()
                    .is_some_and(|info| info["seamothPresent"].as_bool() == Some(true)),
                exosuit_present: info
                    .as_ref()
                    .is_some_and(|info| info["exosuitPresent"].as_bool() == Some(true)),
                rocket_present: info
                    .as_ref()
                    .is_some_and(|info| info["rocketPresent"].as_bool() == Some(true)),
                base_present: info
                    .as_ref()
                    .is_some_and(|info| info["basePresent"].as_bool() == Some(true)),
                seatruck_present: info
                    .as_ref()
                    .is_some_and(|info| info["seatruckPresent"].as_bool() == Some(true)),
                snowfox_present: info
                    .as_ref()
                    .is_some_and(|info| info["snowfoxPresent"].as_bool() == Some(true)),
                alan_in_head: info
                    .as_ref()
                    .is_some_and(|info| info["alanInHead"].as_bool() == Some(true)),
                alan_in_body: info
                    .as_ref()
                    .is_some_and(|info| info["alanInBody"].as_bool() == Some(true)),
                screenshot,
            })
        })
        .collect();
    sort_detected_saves(&mut saves);
    saves
}
/// Largest rect with `size`'s aspect ratio centred in `rect`.
/// PDA ping sprites are not square; painting them into a square
/// rect stretched them, so thumbnails and presence icons both
/// fit through here.
fn fitted_rect(rect: egui::Rect, size: egui::Vec2) -> egui::Rect {
    let scale = (rect.width() / size.x.max(1.0)).min(rect.height() / size.y.max(1.0));
    egui::Rect::from_center_size(rect.center(), size * scale)
}

/// One detected-save card. Returns `(load_clicked, card_rect)`.
///
/// Mirrors the game's load menu (`MainMenuLoadPanel`): screenshot
/// thumbnail, mode, playtime, last-saved date and
/// Cyclops/Seamoth/Exosuit/Rocket presence icons, plus Base via
/// the imported `PingType.Base` PDA icon when available. Atlas
/// adds the slot name, location and an explicit Load button.
///
/// Layout is deterministic, not flow-based: the card width is
/// captured from the parent before the frame is built, and the
/// header (name, badges, Load) is placed in measured rects
/// inside that width. The previous `horizontal_wrapped` row with
/// a nested right-to-left layout staircased wider per card,
/// squeezed the badges to "…" after the Load button consumed
/// the row, and the whole-card click sense intercepted the
/// button. Here the card itself has no click sense at all: only
/// the Load button acts, selection is purely the fill showing
/// which folder is current.
fn detected_save_card(
    ui: &mut egui::Ui,
    save: &DetectedSave,
    selected: bool,
    enabled: bool,
    icons: &mut crate::icon_cache::Cache,
    ping_icons: &std::collections::BTreeMap<String, crate::save_map::PingIcon>,
    data_root: &std::path::Path,
) -> (bool, egui::Rect) {
    let fill = if selected {
        crate::ui_polish::SELECTED_FILL()
    } else {
        crate::ui_polish::CARD_FILL()
    };
    let card_width = ui.available_width();
    let mut load_clicked = false;
    let frame = egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(1_f32, crate::ui_polish::CARD_STROKE()))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .corner_radius(6)
        .show(ui, |ui| {
            // Frame allocation is content + inner margins +
            // stroke on both sides; budgeting only the margins
            // made each card 2pt wider than its parent, which
            // expanded the scroll content and staircased the
            // next card wider still.
            let inner_width = (card_width - 22.0).max(0.0);
            ui.set_width(inner_width);
            ui.set_max_width(inner_width);
            let thumb_width = if inner_width >= 520.0 {
                112.0
            } else if inner_width >= 360.0 {
                84.0
            } else {
                64.0
            };
            let thumb_height = thumb_width * 9.0 / 16.0;
            let gap = 10.0;
            let content_width = (inner_width - thumb_width - gap).max(0.0);
            ui.spacing_mut().item_spacing.x = gap;
            ui.horizontal_top(|ui| {
                // Screenshot thumbnail, fixed 16:9 slot whether or
                // not the slot has one, so cards stay uniform.
                let (thumb_rect, _) = ui.allocate_exact_size(
                    egui::vec2(thumb_width, thumb_height),
                    egui::Sense::hover(),
                );
                let painter = ui.painter_at(thumb_rect);
                // Stroked slot: the fill alone matched the card
                // fill, so a pending or failed screenshot was an
                // invisible blank.
                painter.rect(
                    thumb_rect,
                    4.0,
                    crate::ui_polish::CARD_FILL(),
                    egui::Stroke::new(1_f32, crate::ui_polish::CARD_STROKE()),
                    egui::StrokeKind::Inside,
                );
                let texture = if save.screenshot {
                    icons.get(ui.ctx(), &save.folder, "screenshot.jpg", 0)
                } else {
                    None
                };
                if let Some(texture) = texture {
                    painter.image(
                        texture.id(),
                        fitted_rect(thumb_rect, texture.size_vec2()),
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                } else if !save.screenshot || icons.is_failed(&save.folder, "screenshot.jpg") {
                    painter.text(
                        thumb_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "No Screenshot",
                        egui::TextStyle::Small.resolve(ui.style()),
                        crate::ui_polish::MUTED(),
                    );
                }
                ui.vertical(|ui| {
                    ui.set_width(content_width);
                    ui.set_max_width(content_width);
                    let mut badges: Vec<(String, egui::Color32)> = Vec::new();
                    if let Some(mode) = save.mode {
                        badges.push((mode.to_owned(), crate::ui_polish::MUTED()));
                    }
                    if let Some(play_time) = save.play_time {
                        badges.push((
                            crate::format::duration_short(play_time as f64),
                            crate::ui_polish::MUTED(),
                        ));
                    }
                    if let Some(badge) = save.status_badge {
                        badges.push((badge.to_owned(), crate::ui_polish::GOLD()));
                    }
                    if save.non_slot_folder {
                        badges.push(("Non-Slot Folder".to_owned(), crate::ui_polish::MUTED()));
                    }
                    let spacing = 8.0;
                    let badge_widths: Vec<f32> = badges
                        .iter()
                        .map(|(text, _)| {
                            ui.painter()
                                .layout_no_wrap(
                                    text.clone(),
                                    egui::TextStyle::Small.resolve(ui.style()),
                                    egui::Color32::WHITE,
                                )
                                .size()
                                .x
                                + crate::ui_polish::BADGE_HORIZONTAL_PADDING
                        })
                        .collect();
                    let load_width = crate::ui_polish::button_width(ui, "Load");
                    let badges_width: f32 =
                        badge_widths.iter().sum::<f32>() + spacing * badge_widths.len() as f32;
                    // Badges sit in the header only while the name
                    // keeps a readable slot; narrower cards wrap
                    // them to their own row instead of truncating.
                    let badges_in_header = content_width >= 120.0 + badges_width + load_width;
                    let header_height = ui.spacing().interact_size.y;
                    let (header, _) = ui.allocate_exact_size(
                        egui::vec2(content_width, header_height),
                        egui::Sense::hover(),
                    );
                    let mut right = header.right();
                    let load_rect = egui::Rect::from_min_size(
                        egui::pos2(right - load_width, header.top()),
                        egui::vec2(load_width, header_height),
                    );
                    right = load_rect.left() - spacing;
                    let mut badge_rects: Vec<egui::Rect> = Vec::new();
                    if badges_in_header {
                        for width in badge_widths.iter().rev() {
                            let rect = egui::Rect::from_min_size(
                                egui::pos2(right - width, header.top()),
                                egui::vec2(*width, header_height),
                            );
                            right = rect.left() - spacing;
                            badge_rects.push(rect);
                        }
                        badge_rects.reverse();
                    }
                    let name_rect = egui::Rect::from_min_max(
                        header.min,
                        egui::pos2(right.max(header.left()), header.bottom()),
                    );
                    let mut name_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(name_rect)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    name_ui.add(
                        egui::Label::new(egui::RichText::new(&save.name).strong())
                            .wrap_mode(egui::TextWrapMode::Truncate)
                            .selectable(false),
                    );
                    for ((text, color), rect) in badges.iter().zip(&badge_rects) {
                        let mut badge_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(*rect)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        crate::ui_polish::badge(&mut badge_ui, text, *color);
                    }
                    let mut load_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(load_rect)
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    let load_button = load_ui.add_enabled(
                        enabled && save.load_block.is_none(),
                        egui::Button::new("Load"),
                    );
                    if let Some(reason) = &save.load_block {
                        load_button.clone().disabled_hover_text_once(reason);
                    } else if !enabled {
                        load_button
                            .clone()
                            .disabled_hover_text_once("Already reading a save…");
                    }
                    load_clicked = load_button.clicked();
                    if !badges_in_header && !badges.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = spacing;
                            for (text, color) in &badges {
                                crate::ui_polish::badge_wrapped(ui, text, *color);
                            }
                        });
                    }
                    // Presence icons and last-saved date, as the
                    // game's load menu shows them. A presence with
                    // no imported PDA icon falls back to a text
                    // badge rather than vanishing or prompting.
                    let present: Vec<(&str, &str)> = presence(save)
                        .into_iter()
                        .filter(|(present, _, _)| *present)
                        .map(|(_, ping_type, label)| (ping_type, label))
                        .collect();
                    let date_label = save.date_ticks.and_then(saved_date_label);
                    if !present.is_empty() || date_label.is_some() {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = spacing;
                            for (ping_type, label) in &present {
                                match ping_icons.get(*ping_type) {
                                    Some(icon) => {
                                        let file = if icon.file.contains('/') {
                                            icon.file.clone()
                                        } else {
                                            format!("ping-icons/{}", icon.file)
                                        };
                                        let (rect, response) = ui.allocate_exact_size(
                                            egui::vec2(22.0, 22.0),
                                            egui::Sense::hover(),
                                        );
                                        if let Some(texture) =
                                            icons.get(ui.ctx(), data_root, &file, 0)
                                        {
                                            // Aspect-preserved inside
                                            // the 22pt slot, as the
                                            // map paints ping icons;
                                            // the sprites are not
                                            // square.
                                            ui.painter_at(rect).image(
                                                texture.id(),
                                                fitted_rect(rect, texture.size_vec2()),
                                                egui::Rect::from_min_max(
                                                    egui::Pos2::ZERO,
                                                    egui::pos2(1.0, 1.0),
                                                ),
                                                crate::ui_polish::ACCENT(),
                                            );
                                        }
                                        response.hover_text_once(*label);
                                    }
                                    None => {
                                        crate::ui_polish::badge_wrapped(
                                            ui,
                                            label,
                                            crate::ui_polish::MUTED(),
                                        );
                                    }
                                }
                            }
                            if let Some(date_label) = &date_label {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(date_label).weak())
                                        .selectable(false),
                                );
                            }
                        });
                    }
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(save.folder.display().to_string()).weak(),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap)
                        .selectable(false),
                    );
                });
            });
        });
    (load_clicked, frame.response.rect)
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
                    if output.stdout.len() >= MAX_SNAPSHOT_BYTES {
                        return Err(format!(
                            "Save snapshot exceeds {} MiB; the save is too large for Atlas to load",
                            MAX_SNAPSHOT_BYTES / (1024 * 1024)
                        ));
                    }
                    let mut value: Value = serde_json::from_slice(&output.stdout)
                        .map_err(|e| format!("Invalid snapshot: {e}"))?;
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
    /// Detected save slots for global search: (name, folder,
    /// loadable). Scans on first use, like the Saves tab.
    pub(crate) fn search_slots(&mut self) -> Vec<(String, String, bool)> {
        if self.detected.is_none() || self.detected_game != Some(crate::game_profile::active()) {
            self.refresh_detected();
        }
        self.detected
            .as_ref()
            .map(|saves| {
                saves
                    .iter()
                    .map(|save| {
                        (
                            save.name.clone(),
                            save.folder.to_string_lossy().into_owned(),
                            save.load_block.is_none(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    /// Load one detected slot, as its Load button does.
    pub(crate) fn load_folder(&mut self, ctx: &egui::Context, folder: &str) {
        self.folder = folder.to_owned();
        self.begin_load(ctx);
    }
    /// Collapse the detected-save list immediately when Load is
    /// clicked, rather than waiting for the read to complete.
    /// A failed read keeps the list collapsed; its error label
    /// renders below the list header, so it stays visible.
    fn begin_load(&mut self, ctx: &egui::Context) {
        self.collapse_detected_pending = true;
        ctx.request_repaint();
        self.read(ctx);
    }
    pub(crate) fn show_map_toolbar_value(&mut self, ctx: &egui::Context) -> bool {
        self.show_map_toolbar(ctx)
    }
    pub(crate) fn set_show_map_toolbar(&mut self, ctx: &egui::Context, value: bool) {
        self.show_map_toolbar(ctx);
        self.show_map_toolbar = value;
        ctx.data_mut(|data| {
            data.insert_persisted(egui::Id::new("show-map-toolbar"), value);
        });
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
                    self.load_finished_pending = true;
                }
                Err(error) => self.error = Some(error),
            }
        }
    }
    /// Whether a save load finished since the last call.
    pub fn take_load_finished(&mut self) -> bool {
        std::mem::take(&mut self.load_finished_pending)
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
    /// Load the persisted Show Map Toolbar toggle once. The map
    /// toolbar can render before the Saves tab ever opens, so
    /// both entry points load it.
    pub fn show_map_toolbar(&mut self, ctx: &egui::Context) -> bool {
        if !self.show_map_toolbar_loaded {
            self.show_map_toolbar_loaded = true;
            self.show_map_toolbar = ctx
                .data_mut(|data| data.get_persisted::<bool>(egui::Id::new("show-map-toolbar")))
                .unwrap_or(false);
        }
        self.show_map_toolbar
    }
    /// Save snapshot controls for the shared map toolbar row.
    pub fn map_toolbar_contents(&mut self, ui: &mut egui::Ui) -> bool {
        if !self.show_map_toolbar(ui.ctx()) {
            return false;
        }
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
        // Screenshots change when the game saves again; drop
        // cached thumbnails so Refresh shows the current ones.
        self.save_icons.clear();
        let game = crate::game_profile::active();
        self.detected = Some(merge_detected_saves(
            detected_saves_folders(game)
                .iter()
                .map(|folder| scan_detected_saves(folder, game))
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
            self.show_map_toolbar(ctx);
            if ui
                .checkbox(&mut self.show_map_toolbar, "Show Map Toolbar")
                .hover_text_once("Show the loaded save, Refresh Save and Save Details in the Map toolbar.")
                .changed()
            {
                let value = self.show_map_toolbar;
                ctx.data_mut(|data| {
                    data.insert_persisted(egui::Id::new("show-map-toolbar"), value)
                });
            }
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
                    let load = ui.add_enabled(!self.folder.is_empty(), egui::Button::new("Load and Refresh")); if self.folder.is_empty() { load.disabled_hover_text_once("Choose a save folder first."); } else if load.clicked() { self.begin_load(ctx); }
                    if ui.button("Unload").clicked() { self.snapshot = None; self.loaded = None; self.error = None; }
                });
            });
            let force_collapse = std::mem::take(&mut self.collapse_detected_pending);
            let mut detected_header = crate::ui_polish::CollapsingCustomHeader::with_open(
                ui,
                "detected-saves",
                true,
                force_collapse.then_some(false),
                true,
            );
            let mut refresh_detected = false;
            detected_header.show_header(ui, |ui| {
                // Title toggles like the arrow (the custom header
                // leaves content clicks to the caller, as in the
                // site cards); Refresh stays its own button.
                let mut toggle = false;
                ui.horizontal_wrapped(|ui| {
                    toggle = ui
                        .add(
                            egui::Label::new(egui::RichText::new("Detected Saves").strong())
                                .sense(egui::Sense::click()),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked();
                    if ui.button("Refresh Save List").clicked() {
                        refresh_detected = true;
                    }
                });
                toggle
            });
            if refresh_detected {
                self.refresh_detected();
            }
            detected_header.body(ui, |ui| {
                // Imported PDA icons for presence rows; absent data
                // simply means text badges on the cards.
                let data_root = crate::storage::data_dir();
                let ping_path = data_root.join("ping-icons.json");
                let ping_stamp = (
                    ping_path.clone(),
                    std::fs::metadata(&ping_path)
                        .and_then(|meta| meta.modified())
                        .ok(),
                    std::fs::metadata(&ping_path).map(|meta| meta.len()).unwrap_or(0),
                );
                if self.ping_stamp.as_ref() != Some(&ping_stamp) {
                    self.ping_stamp = Some(ping_stamp);
                    let document = std::fs::read(&ping_path)
                        .ok()
                        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                    self.ping_icons =
                        crate::save_map::parse_ping_icons(document.as_ref()).0;
                    self.save_icons.clear();
                }
                let mut load_detected: Option<String> = None;
                // Taken out so cards can borrow the icon cache mutably
                // while iterating; restored immediately after.
                if let Some(detected) = self.detected.take() {
                    if detected.is_empty() {
                        ui.weak("No saves detected.");
                    }
                    for save in &detected {
                        let selected = self.folder == save.folder.to_string_lossy();
                        let enabled = self.receiver.is_none() && self.picker.is_none();
                        let (load_clicked, _) = detected_save_card(
                            ui,
                            save,
                            selected,
                            enabled,
                            &mut self.save_icons,
                            &self.ping_icons,
                            &data_root,
                        );
                        ui.add_space(crate::ui_polish::SPACE_SM);
                        if load_clicked {
                            load_detected = Some(save.folder.to_string_lossy().into_owned());
                        }
                    }
                    self.detected = Some(detected);
                }
                if let Some(folder) = load_detected {
                    self.folder = folder;
                    self.begin_load(ctx);
                }
            });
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
                // The game seeds locked scanner entries at
                // unlocked=0 before any scan; those are not
                // partial scans and must not inflate the count.
                // The snapshot keeps them for other consumers.
                let rows = values
                    .iter()
                    .filter(|value| key != "partial_scans" || partial_scan_started(value))
                    .map(|value| save_row(save, key, value))
                    .collect();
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
fn partial_scan_started(value: &Value) -> bool {
    value["unlocked"].as_u64().unwrap_or_default() > 0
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
    // Scanner v2 never advances Entry.progress; only
    // `unlocked` (completed scans) moves, so the fraction is
    // unlocked/required, as the game's own scan message shows.
    let (fraction, status) = match required {
        Some(required) => {
            let fraction = (unlocked as f64 / required as f64).min(1.0);
            (
                Some(fraction as f32),
                format!(
                    "{}%, {unlocked} of {required} Scans",
                    (fraction * 100.0).round() as u64
                ),
            )
        }
        None => (None, format!("{unlocked} Scanned")),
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
        || coverage["unresolved_signals"].as_u64().unwrap_or_default() > 0
        // base_plans_available is a top-level snapshot field, not
        // part of coverage; checking coverage alone never tripped.
        || save["base_plans_available"].as_bool() == Some(false)
        || coverage["base_plans_available"].as_bool() == Some(false)
}

/// Headline naming every cause that made the read partial,
/// so it never reads "0 Skipped, 0 Unresolved Positions"
/// when warnings, duplicates, signals or base plans are the
/// actual reason. Zero counts are omitted.
fn coverage_headline(save: &Value) -> String {
    let coverage = &save["coverage"];
    let count = |key: &str| coverage[key].as_u64().unwrap_or_default();
    let mut parts: Vec<String> = Vec::new();
    if count("skipped_records") > 0 {
        parts.push(format!(
            "{} Skipped",
            crate::format::plural(count("skipped_records"), "record", "records")
        ));
    }
    if count("unresolved_positions") > 0 {
        parts.push(format!(
            "{} Unresolved Positions",
            crate::format::grouped(count("unresolved_positions"))
        ));
    }
    if count("unresolved_signals") > 0 {
        parts.push(format!(
            "{} Unresolved Signals",
            crate::format::grouped(count("unresolved_signals"))
        ));
    }
    if count("duplicate_records") > 0 {
        parts.push(format!(
            "{} Duplicate",
            crate::format::plural(count("duplicate_records"), "record", "records")
        ));
    }
    let warnings = coverage["warnings"]
        .as_array()
        .map_or(0, |warnings| warnings.len());
    if warnings > 0 {
        parts.push(crate::format::plural(warnings, "warning", "warnings"));
    }
    if save["base_plans_available"].as_bool() == Some(false)
        || coverage["base_plans_available"].as_bool() == Some(false)
    {
        parts.push("Base Plans Unavailable".into());
    }
    if parts.is_empty() {
        "Partial Read".into()
    } else {
        format!("Partial Read: {}", parts.join(", "))
    }
}

/// Coverage is part of the snapshot, rather than an assumption based on reader success.
pub fn coverage_ui(ui: &mut egui::Ui, save: &Value) {
    let Some(coverage) = save.get("coverage") else {
        ui.weak("Refresh this save to check read coverage.");
        return;
    };
    if coverage_partial(save) {
        ui.colored_label(crate::ui_polish::GOLD(), coverage_headline(save));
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
    fn coverage_headline_names_every_partial_cause() {
        assert_eq!(
            super::coverage_headline(&serde_json::json!({
                "coverage": {"partial": true, "skipped_records": 0,
                             "unresolved_positions": 0,
                             "unresolved_signals": 2,
                             "duplicate_records": 1,
                             "warnings": ["a", "b"]}
            })),
            "Partial Read: 2 Unresolved Signals, 1 record Duplicate, 2 warnings"
        );
        assert_eq!(
            super::coverage_headline(&serde_json::json!({
                "coverage": {"partial": true},
                "base_plans_available": false
            })),
            "Partial Read: Base Plans Unavailable"
        );
        assert!(super::coverage_partial(&serde_json::json!({
            "coverage": {"partial": false, "unresolved_signals": 1}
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
        assert!(!super::partial_scan_started(
            &serde_json::json!({"tech": 801, "unlocked": 0})
        ));
        let row = super::partial_row(
            &save,
            &serde_json::json!({"progress": 0, "tech": 801, "unlocked": 1}),
        );
        assert_eq!(row.label, "Fragment");
        assert!(
            row.badges
                .iter()
                .any(|(badge, _)| badge == "Fragment [801]")
        );
        assert!(row.badges.iter().any(|(badge, _)| badge == "Locked"));
        let partial = row.partial.unwrap();
        assert!((partial.fraction.unwrap() - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!(partial.status, "33%, 1 of 3 Scans");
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
            "\u{feff}{\"version\":2,\"gameTime\":3661,\"dateTicks\":639343397400000000,\"startTicks\":637000000000000000,\"changeSet\":83031,\"protoBufVersion\":13,\"session\":\"abc\",\"gameMode\":0,\"isFallback\":false,\"cyclopsPresent\":true,\"seamothPresent\":false,\"exosuitPresent\":true,\"rocketPresent\":false,\"basePresent\":true,\"seatruckPresent\":true,\"corrupted\":false}\n",
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(
            "slot0001",
            r#"{"version": 2, "protoBufVersion": 13, "dateTicks": 637000000000000000, "gameTime": 120, "gameMode": 3, "corrupted": true}"#,
        );
        write("slot0002", "not json");
        write(
            "backup-copy",
            r#"{"version": 2, "protoBufVersion": 13, "dateTicks": 641000000000000000, "gameTime": 60, "gameMode": 0, "corrupted": false}"#,
        );
        std::fs::write(root.join("slot0000").join("screenshot.jpg"), b"jpeg").unwrap();
        std::fs::create_dir_all(root.join("not-a-save")).unwrap();
        std::fs::write(root.join("loose.txt"), "x").unwrap();

        let saves = super::scan_detected_saves(&root, crate::game_profile::Game::Subnautica);
        let names: Vec<&str> = saves.iter().map(|save| save.name.as_str()).collect();
        assert_eq!(names.len(), 4);
        // dateTicks order, as the game's load menu: the backup
        // copy saved latest first, the old slot last, whatever
        // the file mtimes say.
        assert_eq!(
            names,
            ["backup-copy", "slot0000", "slot0001", "slot0002"],
            "dateTicks order, undated damaged slot last"
        );
        let backup = saves
            .iter()
            .find(|save| save.name == "backup-copy")
            .unwrap();
        assert!(backup.non_slot_folder);
        assert!(backup.load_block.is_none(), "valid backup stays loadable");
        let creative = saves.iter().find(|save| save.name == "slot0001").unwrap();
        assert_eq!(creative.mode, Some("Creative"));
        assert_eq!(creative.play_time, Some(120));
        assert_eq!(creative.status_badge, Some("Corrupted"));
        assert!(creative.load_block.is_some());
        let survival = saves.iter().find(|save| save.name == "slot0000").unwrap();
        assert_eq!(survival.mode, Some("Survival"));
        assert_eq!(survival.play_time, Some(3661));
        assert!(survival.load_block.is_none());
        assert!(!survival.non_slot_folder);
        assert_eq!(survival.date_ticks, Some(639_343_397_400_000_000));
        assert!(survival.cyclops_present && survival.exosuit_present && survival.base_present);
        assert!(survival.seatruck_present && !survival.snowfox_present);
        assert!(!survival.seamoth_present && !survival.rocket_present);
        assert!(survival.screenshot);
        assert!(!creative.screenshot);
        let unreadable = saves.iter().find(|save| save.name == "slot0002").unwrap();
        assert_eq!(unreadable.mode, None);
        assert_eq!(unreadable.play_time, None);
        assert_eq!(unreadable.status_badge, Some("Damaged"));
        assert!(unreadable.load_block.is_some());
        assert!(
            super::scan_detected_saves(
                &root.join("missing"),
                crate::game_profile::Game::Subnautica
            )
            .is_empty()
        );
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
    fn save_load_block_distinguishes_damaged_future_and_other_game() {
        let sn = crate::game_profile::Game::Subnautica;
        let block = |info: serde_json::Value| super::save_load_block(Some(&info), sn);
        assert_eq!(
            block(serde_json::json!({"version": 2, "protoBufVersion": 13})),
            (None, None)
        );
        let (reason, badge) = block(serde_json::json!({"version": 2, "protoBufVersion": 99}));
        assert_eq!(badge, Some("Newer Version"));
        assert!(reason.unwrap().contains("newer game version"));
        // A Below Zero slot picked under Subnautica: distinct
        // unsupported-format reason, not "damaged".
        let (reason, badge) = block(serde_json::json!({"version": 3, "protoBufVersion": 5}));
        assert_eq!(badge, Some("Unsupported Format"));
        assert!(reason.unwrap().contains("protobuf 5"));
        let (_, badge) = block(serde_json::json!({
            "version": 2, "protoBufVersion": 13, "isFallback": true
        }));
        assert_eq!(badge, Some("Damaged"));
        assert!(super::is_slot_folder_name("slot0000"));
        assert!(super::is_slot_folder_name("slot9999"));
        assert!(!super::is_slot_folder_name("slot10000"));
        assert!(!super::is_slot_folder_name("backup-copy"));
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
            .map(|folder| super::scan_detected_saves(folder, crate::game_profile::Game::BelowZero))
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
    #[test]
    fn saved_date_label_uses_local_ticks() {
        assert_eq!(
            super::saved_date_label(639_343_397_400_000_000).as_deref(),
            Some("Saved 31 Dec 2026, 18:49")
        );
        assert_eq!(super::saved_date_label(0), None);
        assert_eq!(super::saved_date_label(-1), None);
        // The game's fallback GameInfo stamps 2015-01-01.
        assert_eq!(
            super::saved_date_label(635_556_672_000_000_000).as_deref(),
            Some("Saved 1 Jan 2015, 00:00")
        );
    }
    #[test]
    fn fitted_rect_preserves_aspect_inside_the_slot() {
        // Tall ping sprite in the square 22pt presence slot:
        // full height, narrower width, centred, never stretched.
        let slot = super::egui::Rect::from_min_size(
            super::egui::pos2(10.0, 20.0),
            super::egui::vec2(22.0, 22.0),
        );
        let tall = super::fitted_rect(slot, super::egui::vec2(32.0, 64.0));
        assert_eq!(tall.size(), super::egui::vec2(11.0, 22.0));
        assert_eq!(tall.center(), slot.center());
        let wide = super::fitted_rect(slot, super::egui::vec2(64.0, 32.0));
        assert_eq!(wide.size(), super::egui::vec2(22.0, 11.0));
        assert_eq!(wide.center(), slot.center());
    }
    #[test]
    fn detected_save_cards_are_uniform_and_only_load_acts() {
        let save = |name: &str| super::DetectedSave {
            name: name.to_owned(),
            folder: std::path::PathBuf::from(format!(
                "/Users/user/Desktop/Subnautica/Subnautica.app/SNAppData/SavedGames/{name}"
            )),
            modified: std::time::SystemTime::UNIX_EPOCH,
            play_time: Some(3661),
            mode: Some("Survival"),
            load_block: None,
            status_badge: None,
            non_slot_folder: false,
            date_ticks: Some(639_343_397_400_000_000),
            cyclops_present: true,
            seamoth_present: false,
            exosuit_present: false,
            rocket_present: false,
            base_present: true,
            seatruck_present: false,
            snowfox_present: false,
            alan_in_head: false,
            alan_in_body: false,
            screenshot: false,
        };
        let saves: Vec<_> = (0..7).map(|i| save(&format!("slot000{i}"))).collect();
        let ctx = super::egui::Context::default();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut icons = crate::icon_cache::Cache::default();
        // Cyclops has an imported icon; Base does not, so Base
        // falls back to a text badge.
        let ping_icons = std::collections::BTreeMap::from([(
            "Cyclops".to_owned(),
            crate::save_map::PingIcon {
                file: "cyclops.png".to_owned(),
                width: 64,
                height: 64,
            },
        )]);
        let mut time = 0.0;
        let mut frame = |icons: &mut crate::icon_cache::Cache,
                         events: Vec<super::egui::Event>|
         -> (super::egui::FullOutput, Vec<super::egui::Rect>, Vec<usize>) {
            time += 1.0 / 60.0;
            let mut rects = Vec::new();
            let mut clicked = Vec::new();
            let output = ctx.run(
                super::egui::RawInput {
                    screen_rect: Some(super::egui::Rect::from_min_size(
                        super::egui::Pos2::ZERO,
                        super::egui::vec2(1500.0, 1000.0),
                    )),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    super::egui::CentralPanel::default().show(ctx, |ui| {
                        crate::ui_polish::reading_column(ui, |ui| {
                            crate::ui_polish::central_scroll(ui, "saves-test-scroll", |ui| {
                                for (index, save) in saves.iter().enumerate() {
                                    let (load, rect) = super::detected_save_card(
                                        ui,
                                        save,
                                        index == 0,
                                        true,
                                        icons,
                                        &ping_icons,
                                        std::path::Path::new("/nonexistent"),
                                    );
                                    rects.push(rect);
                                    if load {
                                        clicked.push(index);
                                    }
                                    ui.add_space(crate::ui_polish::SPACE_SM);
                                }
                            });
                        });
                    });
                },
            );
            (output, rects, clicked)
        };
        let (output, rects, clicked) = frame(&mut icons, Vec::new());
        assert!(clicked.is_empty());
        assert_eq!(rects.len(), 7);
        for rect in &rects {
            assert!(
                (rect.width() - rects[0].width()).abs() < 0.5
                    && (rect.left() - rects[0].left()).abs() < 0.5,
                "cards must not staircase: {rects:?}"
            );
            assert!(rect.width() <= crate::ui_polish::READING_MAX_WIDTH);
        }
        let texts: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                super::egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        for expected in [
            "Survival",
            "1h 1m",
            "Saved 31 Dec 2026, 18:49",
            "Base",
            "Load",
            // Screenshot-less slots show the placeholder.
            "No Screenshot",
        ] {
            assert!(
                texts.iter().any(|text| text == expected),
                "missing full text {expected:?} in {texts:?}"
            );
        }
        assert!(
            !texts.iter().any(|text| text == "…" || text == "..."),
            "badges must not truncate: {texts:?}"
        );
        // Clicking a card body does nothing.
        let body = rects[1].left_top() + super::egui::vec2(40.0, 20.0);
        type FrameFn<'a> = dyn FnMut(
                &mut crate::icon_cache::Cache,
                Vec<super::egui::Event>,
            ) -> (super::egui::FullOutput, Vec<super::egui::Rect>, Vec<usize>)
            + 'a;
        let click = |icons: &mut crate::icon_cache::Cache,
                     frame: &mut FrameFn<'_>,
                     pos: super::egui::Pos2|
         -> Vec<usize> {
            frame(
                icons,
                vec![
                    super::egui::Event::PointerMoved(pos),
                    super::egui::Event::PointerButton {
                        pos,
                        button: super::egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: super::egui::Modifiers::NONE,
                    },
                ],
            );
            frame(
                icons,
                vec![super::egui::Event::PointerButton {
                    pos,
                    button: super::egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: super::egui::Modifiers::NONE,
                }],
            )
            .2
        };
        assert!(click(&mut icons, &mut frame, body).is_empty());
        // Clicking the second card's Load button loads that save.
        let load_pos = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                super::egui::Shape::Text(text) if text.galley.job.text == "Load" => {
                    Some(super::egui::pos2(
                        text.pos.x + text.galley.size().x * 0.5,
                        text.pos.y + text.galley.size().y * 0.5,
                    ))
                }
                _ => None,
            })
            .nth(1)
            .expect("second Load button");
        assert_eq!(click(&mut icons, &mut frame, load_pos), [1]);

        // Narrow cards stay uniform and badges wrap whole
        // instead of truncating.
        let narrow_ctx = super::egui::Context::default();
        let mut narrow_rects = Vec::new();
        let output = narrow_ctx.run(
            super::egui::RawInput {
                screen_rect: Some(super::egui::Rect::from_min_size(
                    super::egui::Pos2::ZERO,
                    super::egui::vec2(420.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                super::egui::CentralPanel::default().show(ctx, |ui| {
                    for save in &saves[..2] {
                        let (_, rect) = super::detected_save_card(
                            ui,
                            save,
                            false,
                            true,
                            &mut icons,
                            &ping_icons,
                            std::path::Path::new("/nonexistent"),
                        );
                        narrow_rects.push(rect);
                        ui.add_space(crate::ui_polish::SPACE_SM);
                    }
                });
            },
        );
        assert_eq!(narrow_rects.len(), 2);
        assert!((narrow_rects[0].width() - narrow_rects[1].width()).abs() < 0.5);
        assert!(narrow_rects.iter().all(|rect| rect.right() <= 420.0));
        let texts: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                super::egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|text| text == "Survival"), "{texts:?}");
        assert!(!texts.iter().any(|text| text == "…" || text == "..."));
    }
    #[test]
    fn detected_list_collapses_on_load_click_not_completion() {
        // Load click collapses immediately; completion does not
        // need to set it again, and failure keeps it collapsed
        // with the error rendered below the list header.
        let mut saves = super::Saves {
            collapse_detected_pending: true,
            ..Default::default()
        };
        let (tx, rx) = std::sync::mpsc::channel();
        saves.receiver = Some(rx);
        tx.send(Err("nope".into())).unwrap();
        saves.poll();
        assert!(saves.collapse_detected_pending);
        assert!(saves.error.is_some());
        assert!(!saves.take_load_finished());
        saves.collapse_detected_pending = false;
        // Successful load: no new collapse pending from poll.
        let (tx, rx) = std::sync::mpsc::channel();
        saves.receiver = Some(rx);
        tx.send(Ok(serde_json::json!({"folder": "slot0000"})))
            .unwrap();
        saves.poll();
        assert!(!saves.collapse_detected_pending);
        saves.collapse_detected_pending = true;
        // Load-finished signal fires once, for the app to turn
        // Floor Plans and Show Interior on.
        assert!(saves.take_load_finished());
        assert!(!saves.take_load_finished());

        // Rendering consumes the pending collapse; the card is
        // hidden, and clicking the header triangle re-expands.
        saves.snapshot = None;
        saves.detected_game = Some(crate::game_profile::active());
        saves.detected = Some(vec![super::DetectedSave {
            name: "slot0000".to_owned(),
            folder: std::path::PathBuf::from("/tmp/slot0000"),
            modified: std::time::SystemTime::UNIX_EPOCH,
            play_time: Some(60),
            mode: Some("Survival"),
            load_block: None,
            status_badge: None,
            non_slot_folder: false,
            date_ticks: None,
            cyclops_present: false,
            seamoth_present: false,
            exosuit_present: false,
            rocket_present: false,
            base_present: false,
            seatruck_present: false,
            snowfox_present: false,
            alan_in_head: false,
            alan_in_body: false,
            screenshot: false,
        }]);
        let ctx = super::egui::Context::default();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut time = 0.0;
        let mut frame = |saves: &mut super::Saves, events: Vec<super::egui::Event>| {
            time += 1.0 / 60.0;
            ctx.run(
                super::egui::RawInput {
                    screen_rect: Some(super::egui::Rect::from_min_size(
                        super::egui::Pos2::ZERO,
                        super::egui::vec2(1200.0, 800.0),
                    )),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| saves.ui(ctx),
            )
        };
        let texts = |output: &super::egui::FullOutput| -> Vec<String> {
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    super::egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        let _output = frame(&mut saves, Vec::new());
        assert!(!saves.collapse_detected_pending, "pending consumed");
        let output = frame(&mut saves, Vec::new());
        assert!(
            !texts(&output).iter().any(|text| text == "slot0000"),
            "card hidden after auto-collapse: {:?}",
            texts(&output)
        );
        let header_pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                super::egui::Shape::Text(text) if text.galley.job.text == "Detected Saves" => {
                    Some(super::egui::pos2(
                        text.pos.x + text.galley.size().x * 0.5,
                        text.pos.y + text.galley.size().y * 0.5,
                    ))
                }
                _ => None,
            })
            .expect("Detected Saves header");
        // The title text itself toggles, not only the triangle.
        let triangle = header_pos;
        for pressed in [true, false] {
            frame(
                &mut saves,
                vec![
                    super::egui::Event::PointerMoved(triangle),
                    super::egui::Event::PointerButton {
                        pos: triangle,
                        button: super::egui::PointerButton::Primary,
                        pressed,
                        modifiers: super::egui::Modifiers::NONE,
                    },
                ],
            );
        }
        let output = frame(&mut saves, Vec::new());
        assert!(
            texts(&output).iter().any(|text| text == "slot0000"),
            "manual expand shows the card again: {:?}",
            texts(&output)
        );
    }
}
