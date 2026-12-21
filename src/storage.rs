//! Imported datasets can live on a separate disk; settings and tool runtimes stay
//! in the application directory. Freeze the path for this process so changing the
//! saved preference cannot redirect a running import or an already opened cache.
//! Each game has its own frozen root; switching games selects that game's root.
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
fn configured(home: &Path, game: crate::game_profile::Game) -> PathBuf {
    let fallback = game.state_at(home).join("data");
    let path = home.join(game.storage_file());
    let Ok(bytes) = std::fs::read(&path) else {
        return fallback;
    };
    match serde_json::from_slice::<Config>(&bytes)
        .map(|c| crate::setup::relocated_path(c.data_directory))
    {
        Ok(directory) if directory.is_absolute() => directory,
        Ok(_) => {
            let _ = CONFIG_ERROR.set(Some(format!(
                "Saved data folder in {} is not an absolute path; using the default folder.",
                path.display()
            )));
            fallback
        }
        Err(error) => {
            let _ = CONFIG_ERROR.set(Some(format!(
                "Saved storage setting {} is unreadable ({error}); using the default data folder. Your imported data has not been deleted.",
                path.display()
            )));
            fallback
        }
    }
}
pub fn data_dir() -> PathBuf {
    data_dir_for(crate::game_profile::active())
}
/// Import cache root for either game, not just the active one.
pub fn data_dir_for(game: crate::game_profile::Game) -> PathBuf {
    static ROOTS: [OnceLock<PathBuf>; 2] = [OnceLock::new(), OnceLock::new()];
    ROOTS[game.index()]
        .get_or_init(|| configured(&crate::setup::app_dir(), game))
        .clone()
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

/// Check writability without touching imported files. Persist only after validation.
fn save_location(home: &Path, directory: &Path) -> Result<(), String> {
    if !directory.is_absolute() {
        return Err("Choose an absolute folder path.".into());
    }
    std::fs::create_dir_all(directory).map_err(|e| format!("Cannot create data folder: {e}"))?;
    let directory = directory.canonicalize().map_err(|e| e.to_string())?;
    // Avoid selecting a game installation or an unrelated nonempty folder.
    if !directory.join("manifest.json").is_file() {
        for entry in std::fs::read_dir(&directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if !is_ignorable_metadata(&entry.file_name()) {
                return Err(format!(
                    "That folder is not empty: it contains {}. Choose an empty folder or an Atlas data folder containing manifest.json.",
                    entry.file_name().to_string_lossy()
                ));
            }
        }
    }
    if directory.join("manifest.json").is_file() {
        let bytes = std::fs::read(directory.join("manifest.json")).map_err(|e| e.to_string())?;
        let manifest =
            serde_json::from_slice(&bytes).map_err(|e| format!("Invalid data manifest: {e}"))?;
        crate::game_profile::validate_manifest(&manifest, crate::game_profile::active())?;
    }
    let probe = directory.join(format!(".atlas-write-check-{}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| format!("Data folder is not writable: {e}"))?;
    drop(file);
    std::fs::remove_file(probe).map_err(|e| e.to_string())?;
    crate::persistence::write_json(
        &home.join(crate::game_profile::active().storage_file()),
        &Config {
            data_directory: directory,
        },
    )
    .map_err(|e| format!("Cannot save storage setting: {e}"))
}

pub struct Settings {
    path: String,
    error: Option<String>,
    picker: Option<std::sync::mpsc::Receiver<Result<Option<String>, String>>>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            path: data_dir().display().to_string(),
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
            egui::RichText::new(format!("Current folder: {}", data_dir().display()))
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
                    .on_disabled_hover_text("A folder picker is already open.");
            }
            if choose.clicked() {
                self.picker = Some(crate::dialogs::spawn(
                    crate::dialogs::Kind::DataFolder,
                    ui.ctx().clone(),
                ));
            }
            if ui.button("Default").clicked() {
                self.path = crate::game_profile::state_dir()
                    .join("data")
                    .display()
                    .to_string();
            }
        });
        ui.label(egui::RichText::new("Choose an empty folder or an existing Atlas data folder. Existing data is not moved.").small().weak());
        if busy {
            ui.label(
                egui::RichText::new(
                    "Wait for imports and exports to finish before changing storage.",
                )
                .small()
                .weak(),
            );
        }
        let changed = Path::new(&self.path) != data_dir();
        let use_folder = ui.add_enabled(
            !busy && changed && self.picker.is_none(),
            egui::Button::new("Use folder and restart"),
        );
        if busy {
            use_folder
                .clone()
                .on_disabled_hover_text("Wait for imports and exports to finish.");
        } else if !changed {
            use_folder
                .clone()
                .on_disabled_hover_text("This is already the current folder.");
        } else if self.picker.is_some() {
            use_folder
                .clone()
                .on_disabled_hover_text("A folder picker is already open.");
        }
        if use_folder.clicked() {
            match save_location(&crate::setup::app_dir(), Path::new(&self.path)) {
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
    #[test]
    fn storage_selection_persists_without_moving_data() {
        let temp = std::env::temp_dir().join(format!("atlas-storage-{}", std::process::id()));
        let home = temp.join("home");
        let target = temp.join("external");
        std::fs::create_dir_all(crate::game_profile::active().state_at(&home).join("data"))
            .unwrap();
        std::fs::write(home.join("data/original"), "unchanged").unwrap();
        assert_eq!(
            configured(&home, crate::game_profile::active()),
            crate::game_profile::active().state_at(&home).join("data")
        );
        save_location(&home, &target).unwrap();
        assert_eq!(
            configured(&home, crate::game_profile::active()),
            target.canonicalize().unwrap()
        );
        assert!(home.join("data/original").is_file());
        assert!(save_location(&home, Path::new("relative")).is_err());
        std::fs::write(target.join("unrelated"), "keep").unwrap();
        assert!(save_location(&home, &target).is_err());
        std::fs::write(target.join("manifest.json"), "{}").unwrap();
        save_location(&home, &target).unwrap();
        std::fs::write(target.join("manifest.json"), r#"{"game_id":"below-zero"}"#).unwrap();
        assert!(save_location(&home, &target).is_err());
        assert_eq!(
            configured(&home, crate::game_profile::active()),
            target.canonicalize().unwrap()
        );
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn folder_with_only_os_metadata_counts_as_empty() {
        let temp =
            std::env::temp_dir().join(format!("atlas-storage-metadata-{}", std::process::id()));
        let home = temp.join("home");
        let target = temp.join("external");
        std::fs::create_dir_all(&target).unwrap();
        // Finder creates .DS_Store in folders that look empty; a stale
        // write-check probe from an interrupted attempt must not block retry.
        std::fs::write(target.join(".DS_Store"), "metadata").unwrap();
        std::fs::write(target.join(".localized"), "").unwrap();
        std::fs::write(target.join(".atlas-write-check-123"), "").unwrap();
        save_location(&home, &target).unwrap();
        assert_eq!(
            configured(&home, crate::game_profile::active()),
            target.canonicalize().unwrap()
        );
        // A real entry still blocks, and the error names it.
        std::fs::write(target.join("unrelated.txt"), "keep").unwrap();
        let error = save_location(&home, &target).unwrap_err();
        assert!(error.contains("unrelated.txt"), "{error}");
        std::fs::remove_dir_all(temp).unwrap();
    }
}
