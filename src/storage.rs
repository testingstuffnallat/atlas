//! One Atlas root holds everything Atlas writes: imported data for
//! both games, settings, logs, downloaded tools and import work.
//! Choosing a custom data directory makes that folder the root, so
//! nothing is written to the platform default folder (on macOS,
//! `~/Library/Application Support/Atlas`) while it is set.
//!
//! The only file kept outside the root is a tiny pointer naming it,
//! stored in the OS config location (macOS `~/Library/Preferences`,
//! Windows `%APPDATA%`, Linux `$XDG_CONFIG_HOME`): without it Atlas
//! could not find the custom folder on the next launch. Choosing a
//! folder never moves files from the previous root; the one
//! exception is a legacy flat dataset already inside the chosen
//! folder, which is reorganised into its subfolder inside that same
//! folder (see migrate_flat_dataset).
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[derive(serde::Serialize, serde::Deserialize)]
struct Config {
    data_directory: PathBuf,
}

static CONFIG_ERROR: OnceLock<Option<String>> = OnceLock::new();
/// Set when a saved storage config exists but cannot be used, so the UI can
/// explain the fallback instead of looking like imported data vanished.
pub fn config_error() -> Option<&'static str> {
    CONFIG_ERROR.get().and_then(|e| e.as_deref())
}

fn set_config_error(message: String) {
    let _ = CONFIG_ERROR.set(Some(message));
}

/// Where the root pointer lives. Deliberately outside the default
/// data folder so a custom root means no writes there at all.
pub fn pointer_path() -> PathBuf {
    // Missing platform variables never fall back to temp: the
    // pointer would be written where a later launch cannot find it.
    // root_error() refuses startup in that state; this path is only
    // for reporting.
    #[cfg(target_os = "windows")]
    let base = crate::setup::env_path("APPDATA").or_else(|| crate::setup::env_path("LOCALAPPDATA"));
    #[cfg(target_os = "macos")]
    let base = crate::setup::env_path("HOME").map(|home| home.join("Library/Preferences"));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let base = crate::setup::env_path("XDG_CONFIG_HOME")
        .or_else(|| crate::setup::env_path("HOME").map(|home| home.join(".config")));
    base.unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("Atlas-unresolved")
    })
    .join("Atlas/data-directory.json")
}

fn read_config(path: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(path).ok()?;
    match serde_json::from_slice::<Config>(&bytes).map(|c| {
        crate::common::normalize_windows_path(&crate::setup::relocated_path(c.data_directory))
    }) {
        Ok(directory) if directory.is_absolute() => Some(directory),
        Ok(_) => {
            set_config_error(format!(
                "Saved data folder in {} is not an absolute path; using the default folder.",
                path.display()
            ));
            None
        }
        Err(error) => {
            // Preserve the unreadable pointer beside the original
            // before any later save can overwrite it.
            let backup = crate::persistence::backup_unreadable(path)
                .map(|backup| format!(" It was kept as {}.", backup.display()))
                .unwrap_or_default();
            set_config_error(format!(
                "Saved storage setting {} is unreadable ({error}); using the default data folder. Your imported data has not been deleted.{backup}",
                path.display()
            ));
            None
        }
    }
}

/// Custom roots chosen by older builds, which stored a per-game
/// imported-data folder inside the default Atlas folder.
fn legacy_roots(default: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for game in crate::game_profile::Game::ALL {
        if let Some(directory) = read_config(&default.join(game.storage_file()))
            && directory != game.state_at(default).join("data")
            && !roots.contains(&directory)
        {
            roots.push(directory);
        }
    }
    roots
}

/// Resolve the Atlas root: pointer first, then a single legacy
/// per-game custom folder (adopted as the root, so its imported data
/// stays put and everything else joins it), else the default.
/// Two different legacy folders cannot both be the one root; that
/// case keeps the default root and per-game data folders until the
/// user chooses a folder again, which then applies to everything.
#[cfg_attr(test, allow(dead_code))]
pub fn configured_root(default: &Path) -> PathBuf {
    configured_root_at(&pointer_path(), default)
}

fn configured_root_at(pointer: &Path, default: &Path) -> PathBuf {
    if let Some(root) = read_config(pointer) {
        return root;
    }
    let legacy = legacy_roots(default);
    if legacy.len() == 1 {
        let root = legacy.into_iter().next().unwrap();
        // A legacy folder was the dataset itself; move that dataset
        // into its subfolder inside the same folder so settings,
        // tools and import work can live beside it without being
        // mistaken for dataset files. Best effort: on failure the
        // dataset stays readable where it was.
        if let Err(error) = migrate_flat_dataset(&root) {
            set_config_error(error);
        }
        return root;
    }
    if legacy.len() > 1 {
        // Two legacy per-game folders cannot both be the one root.
        // Keep both datasets readable where they are, but say so
        // loudly instead of silently breaking the single-root rule.
        set_config_error(format!(
            "Older Atlas versions stored each game's data in a different folder ({}). Both datasets stay where they are for now; choose one folder in Settings, Storage to make it the single Atlas folder for everything. Nothing has been moved or deleted.",
            legacy
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    default.to_owned()
}

fn manifest_game(directory: &Path) -> Option<crate::game_profile::Game> {
    let bytes = std::fs::read(directory.join("manifest.json")).ok()?;
    let value = serde_json::from_slice::<serde_json::Value>(&bytes).ok()?;
    crate::game_profile::Game::from_legacy_id(value["game_id"].as_str()).ok()
}

pub fn data_dir() -> PathBuf {
    data_dir_for(crate::game_profile::active())
}
/// Imported-data folder for either game, inside the Atlas root.
/// A legacy flat data folder adopted as the root keeps its dataset
/// at the root itself; every other layout uses `<state>/data`.
pub fn data_dir_for(game: crate::game_profile::Game) -> PathBuf {
    static ROOTS: [OnceLock<PathBuf>; 2] = [OnceLock::new(), OnceLock::new()];
    ROOTS[game.index()]
        .get_or_init(|| {
            data_dir_at(
                &crate::setup::app_dir(),
                &crate::setup::default_app_dir(),
                game,
            )
        })
        .clone()
}

fn data_dir_at(root: &Path, default: &Path, game: crate::game_profile::Game) -> PathBuf {
    if root == default {
        // No custom root (or two conflicting legacy folders): honour
        // a legacy per-game custom data folder if one was saved.
        if let Some(directory) = read_config(&default.join(game.storage_file())) {
            return directory;
        }
        return game.state_at(default).join("data");
    }
    if manifest_game(root) == Some(game)
        && manifest_game(&game.state_at(root).join("data")) != Some(game)
    {
        return root.to_owned();
    }
    game.state_at(root).join("data")
}

/// Operating systems and file managers drop hidden metadata into folders that
/// look empty, most notably `.DS_Store` on macOS when a folder is created or
/// opened in Finder. Those entries, plus a stale Atlas write-check probe from
/// an interrupted attempt, must not make an otherwise empty folder unusable.
fn is_ignorable_metadata(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    name.starts_with(".atlas-write-check-")
        || matches!(
            name,
            ".DS_Store"
                | ".localized"
                | "Icon\r"
                | ".fseventsd"
                | ".Spotlight-V100"
                | ".Trashes"
                | ".TemporaryItems"
                | "Thumbs.db"
                | "ehthumbs.db"
                | "desktop.ini"
                | "$RECYCLE.BIN"
                | "System Volume Information"
        )
}

/// A folder Atlas already owns: a root from an earlier run, or a
/// legacy flat imported-data folder.
fn looks_like_atlas_root(directory: &Path) -> bool {
    directory.join("manifest.json").is_file()
        || directory.join("data/manifest.json").is_file()
        || directory
            .join("games/below-zero/data/manifest.json")
            .is_file()
        || (directory.join("appearance.json").is_file()
            && directory.join("preferences.json").is_file())
        || directory.join("tools/tool-config.json").is_file()
}

/// Move a legacy flat dataset (manifest at the root) into
/// `<state>/data` inside the same folder. Only entries the manifest
/// lists, plus the manifest and map profiles, are moved; anything
/// else in the folder is left alone. No-op when there is no flat
/// dataset or the subfolder already holds one.
fn migrate_flat_dataset(root: &Path) -> Result<bool, String> {
    let Some(game) = manifest_game(root) else {
        return Ok(false);
    };
    let destination = game.state_at(root).join("data");
    if destination.join("manifest.json").is_file() {
        return Ok(false);
    }
    let bytes = std::fs::read(root.join("manifest.json")).map_err(|e| e.to_string())?;
    let manifest: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid data manifest: {e}"))?;
    let mut entries: Vec<String> = vec!["manifest.json".into(), "map-imports".into()];
    if let Some(files) = manifest["files"].as_object() {
        for relative in files.keys() {
            if let Some(top) = relative.split('/').next()
                && !top.is_empty()
                && top != ".."
                && !entries.iter().any(|e| e == top)
            {
                entries.push(top.to_owned());
            }
        }
    }
    // The destination's own ancestors (data, games/below-zero) must
    // never be moved into themselves.
    entries.retain(|entry| !destination.starts_with(root.join(entry)));
    for entry in &entries {
        if root.join(entry).exists() && destination.join(entry).exists() {
            return Err(format!(
                "Could not reorganise the existing dataset in {}: {} already exists in {}. Nothing was moved.",
                root.display(),
                entry,
                destination.display()
            ));
        }
    }
    std::fs::create_dir_all(&destination).map_err(|e| e.to_string())?;
    let mut moved: Vec<String> = Vec::new();
    for entry in &entries {
        let from = root.join(entry);
        if std::fs::symlink_metadata(&from).is_ok() {
            if let Err(error) = std::fs::rename(&from, destination.join(entry)) {
                // Roll back what already moved, then report what
                // actually remains in the destination instead of
                // claiming nothing moved when rollback also failed.
                let remaining = rollback_moved(root, &destination, &moved, |from, to| {
                    std::fs::rename(from, to)
                });
                return Err(if remaining.is_empty() {
                    format!(
                        "Could not reorganise the existing dataset in {}: {error}. Everything already moved was put back.",
                        root.display()
                    )
                } else {
                    format!(
                        "Could not reorganise the existing dataset in {}: {error}. Rollback was incomplete: {} remain{} in {} and may need moving back manually.",
                        root.display(),
                        remaining.join(", "),
                        if remaining.len() == 1 { "s" } else { "" },
                        destination.display()
                    )
                });
            }
            moved.push(entry.clone());
        }
    }
    Ok(true)
}

/// Move `moved` entries back from `destination` to `root`,
/// returning the entries that actually remain in `destination`
/// afterwards (checked on disk, not assumed from rename results).
fn rollback_moved(
    root: &Path,
    destination: &Path,
    moved: &[String],
    mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Vec<String> {
    for done in moved {
        let _ = rename(&destination.join(done), &root.join(done));
    }
    moved
        .iter()
        .filter(|done| std::fs::symlink_metadata(destination.join(done)).is_ok())
        .cloned()
        .collect()
}

fn validate_manifest_at(directory: &Path) -> Result<(), String> {
    for candidate in [
        directory.to_owned(),
        directory.join("data"),
        directory.join("games/below-zero/data"),
    ] {
        let path = candidate.join("manifest.json");
        if path.is_file() {
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            let manifest: serde_json::Value = serde_json::from_slice(&bytes)
                .map_err(|e| format!("Invalid data manifest: {e}"))?;
            // Either game's dataset may live in the root; only the
            // game identity must be recognisable.
            crate::game_profile::Game::from_legacy_id(manifest["game_id"].as_str())?;
        }
    }
    Ok(())
}

/// Check writability without touching existing files. Persist only
/// after validation. Choosing the default folder clears the pointer
/// (and legacy per-game pointers) instead of writing one.
pub(crate) fn save_location(
    pointer: &Path,
    default: &Path,
    directory: &Path,
) -> Result<(), String> {
    if !directory.is_absolute() {
        return Err("Choose an absolute folder path.".into());
    }
    std::fs::create_dir_all(directory).map_err(|e| format!("Cannot create data folder: {e}"))?;
    let canonical_directory = directory.canonicalize().map_err(|e| e.to_string())?;
    let directory = crate::common::normalize_windows_path(&canonical_directory);
    crate::common::validate_windows_handoff_path(&directory)?;
    // Avoid selecting a game installation or an unrelated nonempty folder.
    if !looks_like_atlas_root(&directory) {
        for entry in std::fs::read_dir(&directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if !is_ignorable_metadata(&entry.file_name()) {
                return Err(format!(
                    "That folder is not empty: it contains {}. Choose an empty folder or an existing Atlas folder.",
                    entry.file_name().to_string_lossy()
                ));
            }
        }
    }
    validate_manifest_at(&directory)?;
    migrate_flat_dataset(&directory)?;
    let probe = directory.join(format!(".atlas-write-check-{}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| format!("Data folder is not writable: {e}"))?;
    drop(file);
    std::fs::remove_file(probe).map_err(|e| e.to_string())?;
    let default_canonical = default
        .canonicalize()
        .unwrap_or_else(|_| default.to_owned());
    if canonical_directory == default_canonical {
        let _ = std::fs::remove_file(pointer);
    } else {
        crate::persistence::write_json(
            pointer,
            &Config {
                data_directory: directory,
            },
        )
        .map_err(|e| format!("Cannot save storage setting: {e}"))?;
    }
    // Legacy per-game pointers inside the default folder must not
    // resurrect an old folder on the next launch.
    for game in crate::game_profile::Game::ALL {
        let _ = std::fs::remove_file(default.join(game.storage_file()));
    }
    Ok(())
}

pub struct Settings {
    path: String,
    error: Option<String>,
    picker: Option<std::sync::mpsc::Receiver<Result<Option<String>, String>>>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            path: crate::setup::app_dir().display().to_string(),
            error: config_error().map(str::to_owned),
            picker: None,
        }
    }
}
impl Settings {
    /// Returns true after a validated change, requesting a fresh process/cache.
    pub fn ui(&mut self, ui: &mut egui::Ui, busy: bool) -> bool {
        if let Some(result) = crate::worker::poll(&mut self.picker) {
            match result.map_err(str::to_owned).and_then(|r| r) {
                Ok(Some(path)) => self.path = path,
                Ok(None) => {}
                Err(error) => self.error = Some(error),
            }
        }
        if self.picker.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        ui.label(
            egui::RichText::new(format!(
                "Current folder: {}",
                crate::setup::app_dir().display()
            ))
            .small()
            .weak(),
        );
        ui.horizontal_wrapped(|ui| {
            let reserved = crate::ui_polish::button_width(ui, "Choose folder…")
                + crate::ui_polish::button_width(ui, "Default")
                + ui.spacing().item_spacing.x * 2.0;
            crate::ui_polish::path_field(ui, &mut self.path, reserved, None);
            let choose = ui.add_enabled(self.picker.is_none(), egui::Button::new("Choose folder…"));
            if self.picker.is_some() {
                choose
                    .clone()
                    .disabled_hover_text_once("A folder picker is already open.");
            }
            if choose.clicked() {
                self.picker = Some(crate::dialogs::spawn(
                    crate::dialogs::Kind::DataFolder,
                    ui.ctx().clone(),
                ));
            }
            if ui.button("Default").clicked() {
                self.path = crate::setup::default_app_dir().display().to_string();
            }
        });
        ui.label(egui::RichText::new("Previous Files Kept").small().weak())
            .hover_text_once("Files are not moved from the previous folder.");
        if busy {
            ui.label(
                egui::RichText::new(
                    "Wait for imports and exports to finish before changing storage.",
                )
                .small()
                .weak(),
            );
        }
        let changed = Path::new(&self.path) != crate::setup::app_dir();
        let use_folder = ui.add_enabled(
            !busy && changed && self.picker.is_none(),
            egui::Button::new("Use Folder and Restart"),
        );
        if busy {
            use_folder
                .clone()
                .disabled_hover_text_once("Wait for imports and exports to finish.");
        } else if !changed {
            use_folder
                .clone()
                .disabled_hover_text_once("This is already the current folder.");
        } else if self.picker.is_some() {
            use_folder
                .clone()
                .disabled_hover_text_once("A folder picker is already open.");
        }
        if use_folder.clicked() {
            match save_location(
                &pointer_path(),
                &crate::setup::default_app_dir(),
                Path::new(&self.path),
            ) {
                Ok(()) => {
                    self.error = None;
                    return true;
                }
                Err(error) => self.error = Some(error),
            }
        }
        if let Some(error) = &self.error {
            crate::ui_polish::error_label(ui, error);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_profile::Game;

    fn fixture(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let temp =
            std::env::temp_dir().join(format!("atlas-storage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let default = temp.join("default");
        let pointer = temp.join("config/Atlas/data-directory.json");
        std::fs::create_dir_all(&default).unwrap();
        (temp, default, pointer)
    }

    #[test]
    fn custom_root_holds_everything_and_pointer_lives_outside_default() {
        let (temp, default, pointer) = fixture("root");
        let target = temp.join("external");
        assert_eq!(configured_root_at(&pointer, &default), default);
        save_location(&pointer, &default, &target).unwrap();
        let root = crate::common::normalize_windows_path(&target.canonicalize().unwrap());
        assert_eq!(configured_root_at(&pointer, &default), root);
        // Imported data for both games sits inside the one root.
        assert_eq!(
            data_dir_at(&root, &default, Game::Subnautica),
            root.join("data")
        );
        assert_eq!(
            data_dir_at(&root, &default, Game::BelowZero),
            root.join("games/below-zero/data")
        );
        // Nothing was written into the default folder.
        assert_eq!(std::fs::read_dir(&default).unwrap().count(), 0);
        assert!(pointer.is_file());
        // Choosing the default again clears the pointer.
        save_location(&pointer, &default, &default).unwrap();
        assert!(!pointer.exists());
        assert_eq!(configured_root_at(&pointer, &default), default);
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn verbatim_pointer_heals_to_ordinary_path() {
        let (temp, default, pointer) = fixture("verbatim-pointer");
        std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
        crate::persistence::write_json(
            &pointer,
            &Config {
                data_directory: PathBuf::from(r"\\?\C:\Users\user\Desktop\atlas-data"),
            },
        )
        .unwrap();
        assert_eq!(
            configured_root_at(&pointer, &default),
            PathBuf::from(r"C:\Users\user\Desktop\atlas-data")
        );
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn legacy_flat_data_folder_is_adopted_as_root() {
        let (temp, default, pointer) = fixture("legacy");
        let target = temp.join("external");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("manifest.json"), r#"{"game_id":"subnautica"}"#).unwrap();
        // Older build: per-game pointer inside the default folder.
        crate::persistence::write_json(
            &default.join(Game::Subnautica.storage_file()),
            &Config {
                data_directory: target.clone(),
            },
        )
        .unwrap();
        let root = configured_root_at(&pointer, &default);
        assert_eq!(root, target);
        // The flat dataset is reorganised into data/ inside the
        // same folder; the other game gets its folder there too.
        assert!(root.join("data/manifest.json").is_file());
        assert_eq!(
            data_dir_at(&root, &default, Game::Subnautica),
            root.join("data")
        );
        assert_eq!(
            data_dir_at(&root, &default, Game::BelowZero),
            root.join("games/below-zero/data")
        );
        // Re-choosing it writes the new pointer and removes the
        // legacy pointer from the default folder.
        save_location(&pointer, &default, &target).unwrap();
        assert!(pointer.is_file());
        assert!(!default.join(Game::Subnautica.storage_file()).exists());
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn rollback_reports_entries_actually_remaining() {
        let (temp, _default, _pointer) = fixture("rollback");
        let destination = temp.join("data");
        std::fs::create_dir_all(&destination).unwrap();
        for name in ["manifest.json", "world.json"] {
            std::fs::write(destination.join(name), b"x").unwrap();
        }
        let moved = vec!["manifest.json".to_owned(), "world.json".to_owned()];
        // world.json rollback fails; manifest.json succeeds.
        let remaining = rollback_moved(&temp, &destination, &moved, |from, to| {
            if from.file_name().is_some_and(|name| name == "world.json") {
                Err(std::io::Error::other("blocked"))
            } else {
                std::fs::rename(from, to)
            }
        });
        assert_eq!(remaining, ["world.json"]);
        assert!(temp.join("manifest.json").exists());
        assert!(destination.join("world.json").exists());
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn unrelated_nonempty_folder_is_rejected_by_name() {
        let (temp, default, pointer) = fixture("reject");
        let target = temp.join("external");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join(".DS_Store"), "metadata").unwrap();
        save_location(&pointer, &default, &target).unwrap();
        std::fs::write(target.join("unrelated.txt"), "keep").unwrap();
        let error = save_location(&pointer, &default, &target).unwrap_err();
        assert!(error.contains("unrelated.txt"), "{error}");
        assert!(save_location(&pointer, &default, Path::new("relative")).is_err());
        std::fs::remove_dir_all(temp).unwrap();
    }
}
