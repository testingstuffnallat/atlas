//! Locate private resources and coordinate cancellable extraction worker processes.
#[path = "setup_runner.rs"]
mod runner;
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui;
/// Pin a child process's home/config/temp/cache locations inside
/// the Atlas root (see runner::root_env). Save reading and data
/// deletion use the same environment as imports.
pub(crate) use runner::root_env as pin_root_env;
#[cfg(all(test, unix))]
use runner::run_command;
use runner::{
    ImportMode, ImportOptions, Message, QueuedImport, import_log_history_dir, import_queue,
};
#[cfg(test)]
use runner::{profile_arguments, read_lines_lossy, validate_bootstrap_ready};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

// Application identity is independent of the supported game.

/// Absolute, non-empty environment path, or None. Empty and
/// relative values are treated as unset: XDG relative paths are
/// invalid by spec, and a relative HOME/APPDATA would make the
/// Atlas root depend on the launch directory.
pub(crate) fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// Why the Atlas root cannot be resolved safely, if it cannot.
/// Missing HOME/APPDATA never falls back to the system temp folder:
/// imported data in temp would vanish and look deleted. `main`
/// refuses to start with this error instead.
pub fn root_error() -> Option<String> {
    for name in ["ATLAS_HOME", "ATLAS_DISTRIBUTION_HOME"] {
        if let Some(value) = std::env::var_os(name)
            && !value.is_empty()
        {
            return if PathBuf::from(&value).is_absolute() {
                None
            } else {
                Some(format!(
                    "{name} is set to a relative path ({}). Set it to an absolute folder, or unset it to use the default Atlas folder.",
                    PathBuf::from(value).display()
                ))
            };
        }
    }
    #[cfg(target_os = "windows")]
    let missing = env_path("LOCALAPPDATA").is_none() && env_path("APPDATA").is_none();
    #[cfg(target_os = "macos")]
    let missing = env_path("HOME").is_none();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let missing = env_path("XDG_DATA_HOME").is_none() && env_path("HOME").is_none();
    missing.then(|| {
        #[cfg(target_os = "windows")]
        let vars = "LOCALAPPDATA and APPDATA are";
        #[cfg(target_os = "macos")]
        let vars = "HOME is";
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let vars = "XDG_DATA_HOME and HOME are";
        format!(
            "{vars} not set to an absolute path, so Atlas cannot find its data folder. It will not use a temporary folder, where imported data would be lost. Set the variable, or set ATLAS_HOME to an absolute Atlas folder."
        )
    })
}

/// Platform default Atlas folder, before any custom data directory.
/// On macOS this is `~/Library/Application Support/Atlas`. When the
/// platform variables are missing this returns a folder beside the
/// working directory only so callers have a path to report;
/// `root_error` makes `main` refuse to start, so nothing is written
/// there or to temp.
pub fn default_app_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    let base = env_path("LOCALAPPDATA").or_else(|| env_path("APPDATA"));
    #[cfg(target_os = "macos")]
    let base = env_path("HOME").map(|home| home.join("Library/Application Support"));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let base = env_path("XDG_DATA_HOME")
        .or_else(|| env_path("HOME").map(|home| home.join(".local/share")));
    let base = base.unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("Atlas-unresolved")
    });
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        #[cfg(not(test))]
        return migrate_home(&base);
        #[cfg(test)]
        base.join("Atlas")
    })
    .clone()
}

/// The one Atlas root for this process: the custom data directory when
/// one is set, otherwise the platform default. Every Atlas-owned file
/// (settings, logs, tools, import work, imported data) lives under
/// this root, so a custom directory receives all of them and nothing
/// is written to the default folder. Frozen per process so changing
/// the saved preference cannot redirect a running import or cache.
/// An absolute ATLAS_HOME (or legacy ATLAS_DISTRIBUTION_HOME)
/// overrides the saved pointer for this process; a relative one is
/// a startup error (see root_error), never silently resolved
/// against the launch directory.
pub fn app_dir() -> PathBuf {
    if let Some(path) = env_path("ATLAS_HOME").or_else(|| env_path("ATLAS_DISTRIBUTION_HOME")) {
        return path;
    }
    #[cfg(test)]
    return default_app_dir();
    #[cfg(not(test))]
    {
        static ROOT: OnceLock<PathBuf> = OnceLock::new();
        ROOT.get_or_init(|| crate::storage::configured_root(&default_app_dir()))
            .clone()
    }
}

/// Rename only an unambiguous previous home. Never merge or overwrite an Atlas
/// folder; if migration fails, retain access to the old data instead of losing it.
fn migrate_home(base: &Path) -> PathBuf {
    let current = base.join("Atlas");
    let legacy = base.join("Subnautica Atlas Distribution");
    if !current.exists()
        && legacy.is_dir()
        && !legacy.is_symlink()
        && std::fs::rename(&legacy, &current).is_err()
    {
        return legacy;
    }
    current
}

/// Stored paths may still name the old home after the atomic directory rename.
/// Custom external data folders and existing paths are left untouched.
pub fn relocated_path(path: PathBuf) -> PathBuf {
    if path.exists() {
        return path;
    }
    let home = default_app_dir();
    if let Some(base) = home.parent()
        && let Ok(relative) = path.strip_prefix(base.join("Subnautica Atlas Distribution"))
    {
        let relocated = home.join(relative);
        if relocated.exists() {
            return relocated;
        }
    }
    path
}
/// Reveal a folder in the OS file manager; best effort, no error surface.
fn open_folder(folder: &Path) {
    crate::common::open_external(folder);
}
/// Files that must all be present before Atlas executes importer code
/// from a resource root. Two marker scripts were too easy for an
/// unrelated directory to imitate; this is the core set every packaged
/// bundle and source checkout carries.
const REQUIRED_RESOURCES: &[&str] = &[
    "distribution/bootstrap_tools.py",
    "distribution/tool-catalog.json",
    "distribution/build-tools.json",
    "distribution/data-sections.json",
    "importer/import_game.py",
    "importer/manage_data.py",
    "importer/data_sections.py",
    "importer/map_artifacts.py",
    "importer/map_profiles.py",
    "tools/build_catalog.py",
    "tools/extract_world.py",
    "tools/extract_events.py",
    "tools/extract_recipes.py",
];

fn path_has_symlink_component(root: &Path, relative: &Path) -> bool {
    let mut current = root.to_path_buf();
    if std::fs::symlink_metadata(&current)
        .map(|metadata| metadata.file_type().is_symlink())
        .unwrap_or(true)
    {
        return true;
    }
    for component in relative.components() {
        current.push(component.as_os_str());
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if !metadata.file_type().is_symlink() => {}
            _ => return true,
        }
    }
    false
}

/// Validate and canonicalise a candidate resource root. The root and
/// every required script/data path must be real files under that root,
/// never symlinks escaping it: Atlas executes these scripts, so a
/// planted link must not redirect execution elsewhere.
fn validated_resources(path: &Path) -> Option<PathBuf> {
    if std::fs::symlink_metadata(path)
        .map(|metadata| metadata.file_type().is_symlink() || !metadata.is_dir())
        .unwrap_or(true)
    {
        return None;
    }
    let root = path.canonicalize().ok()?;
    for relative in REQUIRED_RESOURCES {
        let relative = Path::new(relative);
        if path_has_symlink_component(path, relative) {
            return None;
        }
        let file = path.join(relative);
        if !file.is_file() || !file.canonicalize().ok()?.starts_with(&root) {
            return None;
        }
    }
    Some(root)
}

#[cfg(test)]
fn has_importer_resources(path: &Path) -> bool {
    validated_resources(path).is_some()
}

/// Known layouts only, relative to the executable directory:
/// macOS `Contents/MacOS` beside `Contents/Resources`, other packages
/// beside `resources/`, and a source build under
/// `<checkout>/target/[<triple>/]<profile>/`. Arbitrary ancestors are
/// not searched, so launching Atlas from inside some other tree can
/// never make that tree its importer.
fn executable_resource_candidates(executable_dir: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![
        executable_dir.join("../Resources/atlas-distribution"),
        executable_dir.join("resources/atlas-distribution"),
    ];
    let mut ancestor = executable_dir.parent();
    for _ in 0..2 {
        let Some(parent) = ancestor else { break };
        if parent.file_name().is_some_and(|name| name == "target")
            && let Some(checkout) = parent.parent()
        {
            candidates.push(checkout.to_path_buf());
            break;
        }
        ancestor = parent.parent();
    }
    candidates
}

fn resources_from(
    explicit: Option<PathBuf>,
    executable: Option<PathBuf>,
    current_dir: Option<PathBuf>,
    manifest_dir: PathBuf,
    allow_dev_fallbacks: bool,
) -> PathBuf {
    // An explicitly configured root is an operator choice, but it
    // still has to be a complete, non-symlinked resource tree.
    if let Some(path) = &explicit
        && let Some(root) = validated_resources(path)
    {
        return root;
    }
    if let Some(executable) = executable
        && let Ok(executable) = executable.canonicalize()
        && let Some(directory) = executable.parent()
    {
        for candidate in executable_resource_candidates(directory) {
            if let Some(root) = validated_resources(&candidate) {
                return root;
            }
        }
    }
    // Current-directory and compile-time manifest fallbacks execute
    // code from wherever the process was launched or wherever the
    // checkout used to be. They are development conveniences only and
    // require an explicit opt-in; packaged and source-target layouts
    // above cover normal use without them.
    if allow_dev_fallbacks {
        if let Some(current_dir) = current_dir {
            for candidate in current_dir.ancestors().take(4) {
                if let Some(root) = validated_resources(candidate) {
                    return root;
                }
            }
        }
        if let Some(root) = validated_resources(&manifest_dir) {
            return root;
        }
    }
    // Preserve the explicit or compile-time path for the error message
    // when nothing usable exists anywhere.
    explicit.unwrap_or(manifest_dir)
}

pub fn resources() -> PathBuf {
    resources_from(
        std::env::var_os("ATLAS_DISTRIBUTION_RESOURCES").map(PathBuf::from),
        std::env::current_exe().ok(),
        std::env::current_dir().ok(),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        std::env::var_os("ATLAS_DEV_RESOURCES").is_some_and(|value| value == "1"),
    )
}
fn python_default(root: &Path) -> String {
    // A bundled interpreter may be a symlink, but only within the
    // validated resource root; a link escaping it is not trusted.
    if let Some(root) = validated_resources(root) {
        for path in [
            root.join("runtime/python/bin/python3"),
            root.join("runtime/python/python.exe"),
            root.join("runtime/python/python/bin/python3"),
        ] {
            if path.is_file()
                && path
                    .canonicalize()
                    .is_ok_and(|canonical| canonical.starts_with(&root))
            {
                return path.to_string_lossy().into();
            }
        }
    }
    if cfg!(target_os = "windows") {
        "python".into()
    } else {
        "python3".into()
    }
}
#[cfg(test)]
pub fn normalize_game(input: &Path) -> Result<PathBuf, String> {
    normalize_game_for(crate::game_profile::active(), input)
}
pub fn normalize_game_for(
    expected: crate::game_profile::Game,
    input: &Path,
) -> Result<PathBuf, String> {
    let mut candidates = vec![
        input.to_path_buf(),
        input.join("Subnautica_Data"),
        input.join("SubnauticaZero_Data"),
        input.join("Contents/Resources/Data"),
        input.join("Subnautica.app/Contents/Resources/Data"),
        input.join("SubnauticaZero.app/Contents/Resources/Data"),
    ];
    if let Ok(entries) = std::fs::read_dir(input) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with("_Data") {
                candidates.push(entry.path());
            }
        }
    }
    let root = candidates
        .into_iter()
        .find(|p| {
            p.join("Managed/Assembly-CSharp.dll").is_file()
                && p.join("StreamingAssets/SNUnmanagedData/prefabs.db")
                    .is_file()
        })
        .ok_or_else(|| {
            "Select an installed Subnautica or Below Zero game folder or application.".to_owned()
        })?;
    let worlds = root.join("StreamingAssets/SNUnmanagedData");
    let found = crate::game_profile::Game::ALL
        .into_iter()
        .filter(|game| {
            worlds
                .join(game.capabilities().world_folder)
                .join("biomeMap.bin")
                .is_file()
        })
        .collect::<Vec<_>>();
    if found.len() != 1 || found[0] != expected {
        return Err(format!(
            "Select your {} installation, or switch games with the switcher at the bottom-right of Atlas.",
            expected.label()
        ));
    }
    Ok(root)
}
pub struct Setup {
    profile: crate::game_profile::Game,
    game: String,
    mode: ImportMode,
    python: String,
    assetstudio: String,
    dotnet: String,
    terrain_resolution: u32,
    terrain_full: bool,
    selection: atlas_core::map_artifacts::Selection,
    setup_sections: std::collections::BTreeSet<String>,
    /// Delete confirmation state. Imports start immediately;
    /// dependent regeneration is always enabled.
    confirm_delete: bool,
    regenerate_dependents: bool,
    statuses_refreshing: bool,
    /// Settings → Unfinished → Enable Mesh Depth, synced by the app.
    /// Import Mesh Depth controls are hidden while it is off, the
    /// same gate as the Map Options toggle.
    pub(crate) mesh_depth_feature: bool,
    mesh_depth_resolution: usize,
    mesh_depth_memory_mb: usize,
    warning: Option<String>,
    download: bool,
    running: bool,
    queued: bool,
    cancelled: Arc<AtomicBool>,
    cancel_file: PathBuf,
    cancelling: bool,
    confirm_cancel: bool,
    picking: bool,
    logs: VecDeque<String>,
    /// Full uncapped log on disk (see runner::import_log_path). The
    /// in-memory view stays capped; Copy reads this file.
    log_file: PathBuf,
    /// True once a log line from the current import has arrived, which
    /// proves the latest-copy file belongs to this import, not a stale
    /// previous one. The permanent archive is under logs/imports.
    log_file_current: bool,
    /// Lines received this import, including ones the capped view dropped.
    log_lines_total: usize,
    error: Option<String>,
    receiver: mpsc::Receiver<Message>,
    sender: mpsc::SyncSender<Message>,
    pub ready: bool,
    pub back_requested: bool,
    started: Option<std::time::Instant>,
    progress: f32,
    scripts: Option<serde_json::Value>,
    show_options: bool,
}
/// Restore the last setup selection. Modular selections save
/// grids, meshes, palette, mappings and Mesh Depth meshes;
/// pre-modular saves (`maps`/`textures`) migrate: each map becomes
/// its grid and mesh, each texture selection a mapping plus the
/// shared palette. Without this, reopening setup silently
/// re-checked defaults the user had unchecked.
fn saved_selection(
    profile: crate::game_profile::Game,
) -> (
    atlas_core::map_artifacts::Selection,
    usize,
    usize,
    std::collections::BTreeSet<String>,
) {
    // A corrupt selection is backed up and reported, never silently
    // replaced with defaults that the next save would overwrite.
    let saved: Option<serde_json::Value> = crate::persistence::load_state(
        &profile.state_at(&app_dir()).join("setup-selection.json"),
        None,
    );
    if let Some(saved) = saved.filter(|value| value.is_object()) {
        let pick = |key: &str| -> std::collections::BTreeSet<String> {
            saved[key]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        let resolution = saved["mesh_depth_resolution"]
            .as_u64()
            .map(|value| value as usize)
            .filter(|value| crate::mesh_depth::PRODUCT_RESOLUTIONS.contains(value))
            .unwrap_or(crate::mesh_depth::DEFAULT_RESOLUTION);
        let memory = saved["mesh_depth_memory_mb"]
            .as_u64()
            .map(|value| value as usize)
            .unwrap_or(crate::mesh_depth::DEFAULT_MEMORY_MB)
            .clamp(128, 4096);
        if saved["version"].as_u64().unwrap_or(0) >= 4 {
            let valid_mesh = |id: &String| {
                crate::map_imports::options_for(profile)
                    .iter()
                    .any(|option| &option.id == id)
            };
            let selection = atlas_core::map_artifacts::Selection {
                grids: pick("grids")
                    .into_iter()
                    .filter_map(|id| atlas_core::map_artifacts::grid_id_for(&id))
                    .filter(|id| {
                        atlas_core::map_artifacts::grid_options(profile)
                            .iter()
                            .any(|option| &option.id == id)
                    })
                    .collect(),
                meshes: pick("meshes").into_iter().filter(valid_mesh).collect(),
                palette: saved["palette"].as_bool().unwrap_or(false),
                mappings: pick("mappings").into_iter().filter(valid_mesh).collect(),
                mesh_depth: pick("mesh_depth_meshes")
                    .into_iter()
                    .filter(valid_mesh)
                    .collect(),
            };
            let sections = if saved.get("sections").is_some() {
                crate::data_manager::expand_setup_sections(profile, pick("sections"))
            } else {
                crate::data_manager::default_setup_sections(profile)
            };
            return (selection, resolution, memory, sections);
        }
        let valid: std::collections::BTreeSet<String> = crate::map_imports::options_for(profile)
            .into_iter()
            .map(|o| o.id)
            .collect();
        let maps: std::collections::BTreeSet<String> =
            pick("maps").intersection(&valid).cloned().collect();
        let mut textures: std::collections::BTreeSet<String> =
            pick("textures").intersection(&maps).cloned().collect();
        // Selections saved before this game's texture default
        // existed carry no version and an empty texture set the user
        // never chose; migrate those once. Versioned saves, and
        // games where textures were always the default, respect an
        // empty set as a deliberate choice.
        if saved["version"].as_u64().unwrap_or(0) < 2
            && profile.capabilities().migrate_empty_texture_selection
            && textures.is_empty()
        {
            textures = maps.clone();
        }
        let mut selection = atlas_core::map_artifacts::Selection::from_legacy(&maps, &textures);
        if saved["mesh_depth"].as_bool().unwrap_or(false) {
            selection.mesh_depth = selection.meshes.clone();
        }
        return (
            selection,
            resolution,
            memory,
            crate::data_manager::default_setup_sections(profile),
        );
    }
    (
        atlas_core::map_artifacts::Selection::fresh(profile),
        crate::mesh_depth::DEFAULT_RESOLUTION,
        crate::mesh_depth::DEFAULT_MEMORY_MB,
        crate::data_manager::default_setup_sections(profile),
    )
}
/// Whether a dataset can open normally, needs first import, or
/// needs repair. A valid manifest for this game plus metadata is
/// ready even when individual sections failed: those sections gate
/// themselves. Corrupt, oversized, wrong-game or unknown-game
/// manifests and missing metadata are repair states, never a
/// silently half-open dataset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DatasetReadiness {
    Missing,
    Ready,
    Repair(String),
}

pub fn dataset_readiness(data: &Path, game: crate::game_profile::Game) -> DatasetReadiness {
    let manifest_path = data.join("manifest.json");
    let metadata = match std::fs::metadata(&manifest_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return DatasetReadiness::Missing;
        }
        Err(error) => {
            return DatasetReadiness::Repair(format!(
                "Imported data manifest cannot be read ({error}). Import again to repair this dataset."
            ));
        }
    };
    if !metadata.is_file() || metadata.len() > 4 * 1024 * 1024 {
        return DatasetReadiness::Repair(
            "Imported data manifest is missing or too large. Import again to repair this dataset."
                .into(),
        );
    }
    let manifest = std::fs::read(&manifest_path)
        .map_err(|error| format!("Imported data manifest cannot be read ({error})."))
        .and_then(|bytes| {
            serde_json::from_slice::<serde_json::Value>(&bytes)
                .map_err(|error| format!("Imported data manifest is corrupt ({error})."))
        })
        .and_then(|value| crate::game_profile::validate_manifest(&value, game));
    if let Err(error) = manifest {
        return DatasetReadiness::Repair(format!(
            "{error} Import again to repair this dataset, or choose the matching game or data folder. Nothing has been overwritten."
        ));
    }
    if !data.join("metadata.json").is_file() {
        return DatasetReadiness::Repair(
            "Imported data is missing metadata.json, so the dataset is incomplete. Import again to repair it."
                .into(),
        );
    }
    DatasetReadiness::Ready
}

impl Setup {
    /// First-import setup for the active game: the full setup
    /// screen form, as opposed to the Import Data tab, which only
    /// manages or reimports parts of an existing dataset.
    pub fn first_import(error: Option<String>) -> Self {
        Self::first_import_for(crate::game_profile::active(), error)
    }
    /// First-import setup for one named game, independent of which
    /// game is active.
    pub fn first_import_for(profile: crate::game_profile::Game, error: Option<String>) -> Self {
        let (sender, receiver) = mpsc::sync_channel(256);
        let selection = saved_selection(profile);
        Self {
            profile,
            game: crate::persistence::load_state::<Option<String>>(
                &profile.state_at(&app_dir()).join("import-path.json"),
                None,
            )
            .or_else(|| {
                std::fs::read(crate::storage::data_dir_for(profile).join("manifest.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .and_then(|value| {
                        value
                            .get("source_game")
                            .and_then(|p| p.as_str())
                            .map(str::to_owned)
                    })
            })
            .unwrap_or_else(|| {
                if cfg!(target_os = "macos") {
                    profile
                        .capabilities()
                        .mac_steam_app
                        .and_then(|relative| {
                            std::env::var_os("HOME")
                                .map(PathBuf::from)
                                .map(|home| home.join(relative))
                        })
                        .filter(|p| p.is_dir())
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                } else {
                    String::new()
                }
            }),
            mode: ImportMode::Full,
            python: python_default(&resources()),
            assetstudio: String::new(),
            dotnet: String::new(),
            terrain_resolution: 2048,
            terrain_full: !profile.capabilities().scanner_terrain,
            selection: selection.0,
            mesh_depth_feature: false,
            mesh_depth_resolution: selection.1,
            mesh_depth_memory_mb: selection.2,
            confirm_delete: false,
            regenerate_dependents: true,
            statuses_refreshing: false,
            warning: None,
            setup_sections: selection.3,
            download: true,
            running: false,
            queued: false,
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_file: PathBuf::new(),
            cancelling: false,
            confirm_cancel: false,
            picking: false,
            logs: VecDeque::new(),
            log_file: runner::import_log_path(&app_dir()),
            log_file_current: false,
            log_lines_total: 0,
            error,
            receiver,
            sender,
            ready: false,
            back_requested: false,
            started: None,
            progress: 0.,
            scripts: None,
            show_options: false,
        }
    }
    #[cfg(test)]
    pub(crate) fn test_activity(
        profile: crate::game_profile::Game,
        running: bool,
        error: Option<String>,
    ) -> Self {
        let mut setup = Self::first_import_for(profile, error);
        setup.running = running;
        setup
    }
    #[cfg(test)]
    pub(crate) fn test_queued_activity(profile: crate::game_profile::Game) -> Self {
        let mut setup = Self::test_activity(profile, true, None);
        setup.queued = true;
        setup
    }
    pub fn profile(&self) -> crate::game_profile::Game {
        self.profile
    }
    fn state_dir(&self) -> PathBuf {
        self.profile.state_at(&app_dir())
    }
    fn below_zero(&self) -> bool {
        self.profile == crate::game_profile::Game::BelowZero
    }
    pub fn encyclopedia_import() -> Self {
        Self::encyclopedia_import_for(crate::game_profile::active())
    }
    pub fn encyclopedia_import_for(profile: crate::game_profile::Game) -> Self {
        let mut setup = Self::first_import_for(profile, None);
        setup.mode = ImportMode::Encyclopedia;
        setup
    }
    pub fn crafting_import() -> Self {
        Self::crafting_import_for(crate::game_profile::active())
    }
    pub fn crafting_import_for(profile: crate::game_profile::Game) -> Self {
        let mut setup = Self::first_import_for(profile, None);
        setup.mode = ImportMode::Crafting;
        setup
    }
    pub fn events_import() -> Self {
        Self::events_import_for(crate::game_profile::active())
    }
    pub fn events_import_for(profile: crate::game_profile::Game) -> Self {
        let mut setup = Self::first_import_for(profile, None);
        setup.mode = ImportMode::Events;
        setup
    }
    pub fn section_import(key: String) -> Self {
        Self::section_import_for(crate::game_profile::active(), key)
    }
    /// Section import for one named game, independent of the active
    /// game: background/Data Manager jobs carry their own game.
    pub fn section_import_for(profile: crate::game_profile::Game, key: String) -> Self {
        let mut setup = Self::first_import_for(profile, None);
        if key != "all" {
            setup.mode = ImportMode::Section(key);
        }
        setup
    }
    pub fn profile_import(request: crate::map_imports::Request) -> Self {
        Self::profile_import_for(crate::game_profile::active(), request)
    }
    pub fn profile_import_for(
        profile: crate::game_profile::Game,
        request: crate::map_imports::Request,
    ) -> Self {
        let mut setup = Self::first_import_for(profile, None);
        setup.regenerate_dependents = true;
        setup.mode = ImportMode::Profile(request);
        setup
    }
    pub fn changed_profile(&self) -> Option<String> {
        if let ImportMode::Profile(request) = &self.mode {
            if request.artifacts.len() == 1
                && request.artifacts[0].kind != atlas_core::map_artifacts::ArtifactKind::Palette
            {
                Some(request.primary_id())
            } else {
                Some("all".into())
            }
        } else {
            None
        }
    }
    /// Verified artifact statuses for this job's game and data
    /// root, from the shared metadata-stamped cache: verification
    /// re-runs in the background only when artifact or failure
    /// metadata changes, not synchronously every second.
    fn statuses(&mut self) -> atlas_core::map_artifacts::Statuses {
        let (statuses, refreshing) = atlas_core::map_artifacts::statuses_cached(
            self.profile,
            &crate::storage::data_dir_for(self.profile),
        );
        self.statuses_refreshing = refreshing;
        statuses
    }
    /// The artifact plan this job will run, for delete
    /// confirmation and estimates. Full setup requests the selected artifacts plus
    /// opted-in Mesh Depth pairs; routed core sections request
    /// their artifacts; other modes request none.
    fn artifact_plan(&mut self) -> Option<(String, atlas_core::map_artifacts::ImportPlan)> {
        let statuses = self.statuses();
        let mode = self.mode.clone();
        match &mode {
            ImportMode::Full => {
                let mut requested = self.selection.artifacts();
                if self.mesh_depth_feature {
                    requested.extend(self.selection.mesh_depth_pairs());
                }
                Some((
                    "import".into(),
                    atlas_core::map_artifacts::plan_import(
                        &requested,
                        &statuses,
                        self.regenerate_dependents,
                    ),
                ))
            }
            ImportMode::Profile(request) => {
                let plan = if request.is_delete() {
                    atlas_core::map_artifacts::plan_delete(&request.artifacts, &statuses)
                } else {
                    atlas_core::map_artifacts::plan_import(
                        &request.artifacts,
                        &statuses,
                        self.regenerate_dependents,
                    )
                };
                Some((request.action.clone(), plan))
            }
            ImportMode::Section(key)
                if matches!(
                    key.as_str(),
                    "terrain" | "mesh3d" | "terrain-colours" | "map" | "all"
                ) =>
            {
                let requested = crate::map_imports::section_artifacts(
                    key,
                    self.terrain_full,
                    self.terrain_resolution,
                );
                Some((
                    "import".into(),
                    atlas_core::map_artifacts::plan_import(
                        &requested,
                        &statuses,
                        self.regenerate_dependents,
                    ),
                ))
            }
            _ => None,
        }
    }
    pub(crate) fn mcp_configure(&mut self, game_path: Option<&str>) -> Result<(), String> {
        if let Some(path) = game_path {
            let game = normalize_game_for(self.profile, Path::new(path))?;
            self.game = game.to_string_lossy().into_owned();
        }
        Ok(())
    }
    pub(crate) fn mcp_status(&self) -> serde_json::Value {
        let (label, progress, info, remaining) = self.footer();
        serde_json::json!({"label":label,"progress":progress,"info":info,"remaining":remaining,"running":self.running,"queued":self.queued,"ready":self.ready,"cancelled":self.cancelled.load(Ordering::Acquire),"cancelling":self.cancelling,"error":self.error,"log_file":self.log_file.display().to_string(),"logs":self.logs.iter().rev().take(20).collect::<Vec<_>>()})
    }
    fn save_selection(&self) {
        crate::persistence::save(
            &self.state_dir().join("setup-selection.json"),
            &serde_json::json!({
                "version": 5,
                "sections": self.setup_sections,
                "grids": self.selection.grids,
                "meshes": self.selection.meshes,
                "palette": self.selection.palette,
                "mappings": self.selection.mappings,
                "mesh_depth_meshes": self.selection.mesh_depth,
                "mesh_depth": !self.selection.mesh_depth.is_empty(),
                "mesh_depth_resolution": self.mesh_depth_resolution,
                "mesh_depth_memory_mb": self.mesh_depth_memory_mb,
            }),
        );
    }

    fn mesh_depth_explicit(&self) -> bool {
        matches!(&self.mode, ImportMode::Profile(request)
        if request.action == "generate"
            && request.artifacts.iter().any(|artifact| {
                artifact.kind == atlas_core::map_artifacts::ArtifactKind::MeshDepth
            }))
    }
    fn mesh_depth_applies(&self) -> bool {
        match &self.mode {
            ImportMode::Full => true,
            ImportMode::Profile(request) => {
                request.action != "delete"
                    && request.artifacts.iter().any(|artifact| {
                        matches!(
                            artifact.kind,
                            atlas_core::map_artifacts::ArtifactKind::Mesh
                                | atlas_core::map_artifacts::ArtifactKind::Grid
                                | atlas_core::map_artifacts::ArtifactKind::MeshDepth
                        )
                    })
            }
            ImportMode::Section(key) => {
                matches!(key.as_str(), "terrain" | "mesh3d" | "map" | "all")
            }
            _ => false,
        }
    }
    fn mesh_depth_opted_in(&self) -> bool {
        self.mesh_depth_explicit()
            || !self.selection.mesh_depth.is_empty()
            || matches!(&self.mode, ImportMode::Profile(request)
                if request.action == "reimport" && self.regenerate_dependents)
    }
    fn mesh_depth_snapshot(&self) -> Option<crate::mesh_depth::GenerateOptions> {
        (self.mesh_depth_feature && self.mesh_depth_applies() && self.mesh_depth_opted_in()).then(
            || {
                crate::mesh_depth::GenerateOptions {
                    resolution: self.mesh_depth_resolution,
                    memory_mb: self.mesh_depth_memory_mb,
                }
                .sanitized()
            },
        )
    }
    /// Mesh Depth Map opt-in, resolution and memory budget. Shown
    /// only while Enable Mesh Depth is on, in Full setup, map
    /// profile imports, map section imports and explicit
    /// generation for an existing import.
    /// One exact catalogue section checkbox with estimate/status
    /// badges. Toggling applies visible dependency rules.
    fn section_checkbox(
        selected_sections: &mut std::collections::BTreeSet<String>,
        profile: crate::game_profile::Game,
        ui: &mut egui::Ui,
        part: &crate::data_manager::Part,
        status: Option<crate::data_manager::SectionState>,
    ) -> bool {
        let below_zero = profile == crate::game_profile::Game::BelowZero;
        let mut selected = selected_sections.contains(&part.key);
        // Badge sits inline beside the label and goes below it
        // only when the column is too narrow for both, so a long
        // label can never overlap or squeeze it into an ellipsis.
        let badge = crate::map_imports::section_status_label(status).or_else(|| {
            crate::estimates::section_known(&part.key, below_zero).map(|_| {
                let estimate = crate::estimates::section_estimate(&part.key, below_zero);
                let inferred = crate::estimates::section_inferred(&part.key, below_zero);
                (
                    if inferred {
                        format!("~{estimate}")
                    } else {
                        estimate
                    },
                    crate::ui_polish::MUTED(),
                )
            })
        });
        let cell_width = ui.available_width();
        let changed = crate::map_imports::checkbox_with_badge(
            ui,
            &mut selected,
            &crate::identifiers::id_label(&part.label, &part.key),
            badge,
            cell_width,
        );
        if changed {
            crate::data_manager::toggle_setup_section(
                selected_sections,
                profile,
                &part.key,
                selected,
            );
        }
        changed
    }

    /// Selected estimate for one group: bytes sum, time is the
    /// slowest selected part (parts import in parallel), unknown
    /// parts flagged rather than counted as free.
    fn group_estimate_label(&self, group: &str) -> Option<String> {
        let selected: Vec<_> = crate::data_manager::setup_parts(self.profile)
            .into_iter()
            .filter(|part| {
                part.group == group
                    && !crate::data_manager::is_unfinished_part(&part.key)
                    && self.setup_sections.contains(&part.key)
            })
            .collect();
        self.parts_estimate_label(selected)
    }

    fn unfinished_estimate_label(&self) -> Option<String> {
        let selected: Vec<_> = crate::data_manager::setup_parts(self.profile)
            .into_iter()
            .filter(|part| {
                crate::data_manager::is_unfinished_part(&part.key)
                    && self.setup_sections.contains(&part.key)
            })
            .collect();
        let mut label = self.parts_estimate_label(selected);
        if self.mesh_depth_feature && !self.selection.mesh_depth.is_empty() {
            let (bytes, seconds) = crate::estimates::mesh_depth(self.mesh_depth_resolution);
            let count = self.selection.mesh_depth.len() as f64;
            let mesh_depth = format!(
                "~{}",
                crate::estimates::total_estimate(bytes * count, seconds * count)
            );
            label = Some(match label {
                Some(existing) => format!("{existing}, Mesh Depth {mesh_depth}"),
                None => format!("Mesh Depth {mesh_depth}"),
            });
        }
        label
    }

    fn parts_estimate_label(&self, selected: Vec<&crate::data_manager::Part>) -> Option<String> {
        if selected.is_empty() {
            return None;
        }
        let mut bytes = 0.0;
        let mut seconds = 0.0_f64;
        let mut unknown = false;
        for part in selected {
            match crate::estimates::section_known(&part.key, self.below_zero()) {
                Some((part_bytes, part_seconds)) => {
                    bytes += part_bytes;
                    seconds = seconds.max(part_seconds);
                }
                None => unknown = true,
            }
        }
        Some(if bytes == 0.0 && seconds == 0.0 {
            "Estimate Unknown".into()
        } else if unknown {
            format!(
                "~{}, Some Unknown",
                crate::estimates::total_estimate(bytes, seconds)
            )
        } else {
            format!("~{}", crate::estimates::total_estimate(bytes, seconds))
        })
    }

    /// Exact section checkboxes in structural rows of `columns`
    /// equal cells: each row's cells allocated side by side so
    /// labels/badges wrap inside their own column and never
    /// overlap the neighbouring column. Two columns stack to one
    /// when a cell would be too narrow for label plus badge.
    /// Returns true on change.
    fn section_rows(
        selected_sections: &mut std::collections::BTreeSet<String>,
        profile: crate::game_profile::Game,
        ui: &mut egui::Ui,
        parts: &[&crate::data_manager::Part],
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
        columns: usize,
    ) -> bool {
        let mut changed = false;
        let gap = crate::ui_polish::SPACE_SM;
        let available = ui.available_width();
        let columns = if columns >= 2 && available >= 640.0 && parts.len() > 1 {
            2
        } else {
            1
        };
        let cell_width = if columns == 2 {
            ((available - gap) / 2.0).min(760.0)
        } else {
            available.min(760.0)
        };
        for row in parts.chunks(columns) {
            ui.horizontal_top(|ui| {
                // Exact cell accounting: no item spacing and no
                // trailing gap, or the row is wider than its card
                // and the card grows a little every frame.
                ui.spacing_mut().item_spacing.x = 0.0;
                for (index, part) in row.iter().enumerate() {
                    if index > 0 {
                        ui.add_space(gap);
                    }
                    ui.allocate_ui_with_layout(
                        egui::vec2(cell_width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(cell_width);
                            changed |= Self::section_checkbox(
                                selected_sections,
                                profile,
                                ui,
                                part,
                                statuses.get(&part.key).copied(),
                            );
                        },
                    );
                }
            });
        }
        changed
    }

    /// Compact group card of exact section checkboxes under a
    /// plain heading with the group total: ordinary groups stay
    /// visible on the one-screen dashboard, so they do not
    /// collapse. `columns` is one in the dashboard's right
    /// column, two when the dashboard stacks at narrow widths.
    fn section_group(
        &mut self,
        ui: &mut egui::Ui,
        group: &str,
        title: &str,
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
        columns: usize,
    ) {
        let parts: Vec<_> = crate::data_manager::setup_parts(self.profile)
            .into_iter()
            .filter(|part| {
                part.group == group
                    && part.key != "world"
                    && !crate::data_manager::is_unfinished_part(&part.key)
            })
            .collect();
        if parts.is_empty() {
            return;
        }
        crate::ui_polish::card_compact(ui, |ui| {
            let total = self.group_estimate_label(group);
            crate::map_imports::heading_with_badge(ui, title, total);
            if Self::section_rows(
                &mut self.setup_sections,
                self.profile,
                ui,
                &parts,
                statuses,
                columns,
            ) {
                self.save_selection();
            }
        });
    }

    /// Collapsed Unfinished card at the bottom of advanced setup:
    /// unfinished model sections plus, when Settings enables it,
    /// per-mesh Mesh Depth selection and generation controls.
    fn unfinished_group(
        &mut self,
        ui: &mut egui::Ui,
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
        artifact_statuses: &atlas_core::map_artifacts::Statuses,
        columns: usize,
    ) {
        let parts: Vec<_> = crate::data_manager::setup_parts(self.profile)
            .into_iter()
            .filter(|part| crate::data_manager::is_unfinished_part(&part.key))
            .collect();
        let selected_count = parts
            .iter()
            .filter(|part| self.setup_sections.contains(&part.key))
            .count()
            + if self.mesh_depth_feature {
                self.selection.mesh_depth.len()
            } else {
                0
            };
        crate::ui_polish::card_compact(ui, |ui| {
            let mut heading = format!("Unfinished – {selected_count} Selected");
            if let Some(total) = self.unfinished_estimate_label() {
                heading.push_str(&format!(", {total}"));
            }
            crate::ui_polish::collapsing_header(ui, &heading)
                .id_salt("setup-unfinished")
                .default_open(false)
                .show(ui, |ui| {
                    if Self::section_rows(
                        &mut self.setup_sections,
                        self.profile,
                        ui,
                        &parts,
                        statuses,
                        columns,
                    ) {
                        self.save_selection();
                    }
                    if self.mesh_depth_feature {
                        if crate::map_imports::mesh_depth_selection_controls(
                            ui,
                            self.profile,
                            Some(artifact_statuses),
                            &mut self.selection,
                            self.mesh_depth_resolution,
                        ) {
                            if !self.selection.mesh_depth.is_empty()
                                && !self.setup_sections.contains("world")
                            {
                                self.setup_sections.insert("world".into());
                            }
                            self.save_selection();
                        }
                        self.mesh_depth_controls(ui);
                    }
                });
        });
    }

    /// Mesh Depth resolution and memory budget. The per-mesh
    /// opt-in lives in the modular selection controls and Import
    /// Data rows; this only sizes generation. Shown only while
    /// Enable Mesh Depth is on.
    fn mesh_depth_controls(&mut self, ui: &mut egui::Ui) {
        if !self.mesh_depth_feature || !self.mesh_depth_applies() {
            return;
        }
        if !self.mesh_depth_opted_in() && !matches!(self.mode, ImportMode::Full) {
            return;
        }
        ui.separator();
        ui.strong("Mesh Depth");
        let mut changed = false;
        crate::ui_polish::labelled_combo_box(
            ui,
            "Mesh Depth Resolution",
            format!(
                "{} × {}",
                self.mesh_depth_resolution, self.mesh_depth_resolution
            ),
            |ui| {
                for resolution in crate::mesh_depth::PRODUCT_RESOLUTIONS {
                    changed |= ui
                        .selectable_value(
                            &mut self.mesh_depth_resolution,
                            resolution,
                            format!("{resolution} × {resolution}"),
                        )
                        .changed();
                }
            },
        );
        changed |= crate::ui_polish::slider(
            ui,
            egui::Slider::new(&mut self.mesh_depth_memory_mb, 128..=4096)
                .step_by(128.0)
                .text("Mesh Depth Memory")
                .suffix(" MB"),
            "Mesh Depth Memory",
            "4096 MB",
        )
        .changed();
        if changed {
            self.save_selection();
        }
        let (bytes, seconds) = crate::estimates::mesh_depth(self.mesh_depth_resolution);
        ui.weak(format!(
            "{} per Mesh",
            crate::estimates::option_estimate(bytes, seconds)
        ));
    }
    pub fn start_saved(&mut self, ctx: &egui::Context) -> bool {
        self.start(ctx);
        self.running
    }
    fn start(&mut self, ctx: &egui::Context) {
        if self.running {
            return;
        }
        if matches!(self.mode, ImportMode::Full)
            && self.selection.is_empty()
            && self.setup_sections.is_empty()
        {
            self.error = Some("Select at least one map artifact or data section.".into());
            return;
        }
        // Dependent regeneration is not optional in the import
        // flow: mesh reimports regenerate existing mappings and
        // Mesh Depth sidecars automatically.
        self.regenerate_dependents = true;
        if let ImportMode::Profile(request) = &mut self.mode {
            request.regenerate_dependents = true;
        }
        let deletion =
            matches!(&self.mode, ImportMode::Profile(request) if request.action == "delete");
        // Explicit Mesh Depth generation needs no game folder when
        // its mesh and grid are already imported; missing
        // prerequisites are imported first, which does need it.
        let explicit_mesh_depth = self.mesh_depth_explicit()
            && self
                .artifact_plan()
                .is_some_and(|(_, plan)| plan.prerequisites.is_empty());
        let game = if deletion || explicit_mesh_depth {
            Ok(PathBuf::new())
        } else {
            normalize_game_for(self.profile, Path::new(&self.game))
        };
        match game {
            Err(error) => self.error = Some(error),
            Ok(game) => {
                if !deletion && !self.mesh_depth_explicit() {
                    crate::persistence::save(
                        &self.state_dir().join("import-path.json"),
                        &self.game,
                    );
                }
                if matches!(self.mode, ImportMode::Full) || self.mesh_depth_explicit() {
                    self.save_selection();
                }
                self.running = true;
                self.queued = true;
                self.cancelled = Arc::new(AtomicBool::new(false));
                static NEXT: AtomicU64 = AtomicU64::new(0);
                self.cancel_file = app_dir().join(format!(
                    "import-{}-{}.cancel",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                self.error = None;
                self.warning = None;
                self.logs.clear();
                self.log_file_current = false;
                self.log_lines_total = 0;
                self.scripts = None;
                self.show_options = false;
                self.cancelling = false;
                let options = ImportOptions {
                    game_id: self.profile.id(),
                    game,
                    terrain_resolution: self.terrain_resolution,
                    terrain_full: self.terrain_full,
                    selection: self.selection.clone(),
                    setup_sections: self.setup_sections.clone(),
                    python: self.python.clone(),
                    assetstudio: self.assetstudio.clone(),
                    dotnet: self.dotnet.clone(),
                    download: self.download,
                    root: resources(),
                    home: app_dir(),
                    data: crate::storage::data_dir_for(self.profile),
                    scratch: app_dir().join("import-work").join(self.profile.id()),
                    mode: self.mode.clone(),
                    mesh_depth: self.mesh_depth_snapshot(),
                    cancel_file: self.cancel_file.clone(),
                    log_file: self.log_file.clone(),
                };
                if import_queue()
                    .try_send(QueuedImport {
                        options,
                        sender: self.sender.clone(),
                        context: ctx.clone(),
                        cancelled: self.cancelled.clone(),
                    })
                    .is_err()
                {
                    self.running = false;
                    self.queued = false;
                    self.error = Some("Import queue is full or unavailable. Wait for queued imports to finish, then start this one again.".into());
                }
            }
        }
    }
    pub fn changes_map(&self) -> bool {
        match &self.mode {
            ImportMode::Full => true,
            ImportMode::Section(key) => crate::data_manager::affects_map(key),
            _ => false,
        }
    }
    pub fn is_running(&self) -> bool {
        self.running
    }
    pub fn is_queued(&self) -> bool {
        self.queued
    }
    pub fn cancel(&self) {
        if self.running {
            self.cancelled.store(true, Ordering::Release);
            let _ = std::fs::create_dir_all(app_dir());
            let _ = std::fs::write(&self.cancel_file, b"cancel");
        }
    }
    /// Ask before cancelling: every Cancel surface routes here so a
    /// stray click cannot stop a long import.
    pub fn request_cancel(&mut self) {
        if self.running && !self.cancelling {
            self.confirm_cancel = true;
        }
    }
    /// Render this job's cancel confirmation, if requested. The
    /// popup names the game and job, states the consequences, and
    /// offers Keep Importing as the safe option.
    pub fn cancel_confirmation(&mut self, ctx: &egui::Context) {
        if !self.confirm_cancel {
            return;
        }
        if !self.running || self.cancelling {
            self.confirm_cancel = false;
            return;
        }
        let body = if self.queued {
            format!(
                "Cancel the queued {} import for {}? It will be removed from the queue and will not start. Other imports are not affected.",
                self.job_title(),
                self.profile.label()
            )
        } else {
            format!(
                "Cancel the {} import for {}? It stops after the current tool step, progress in this job is lost, and it will need to be started again. Existing imported data is retained, but anything this job had not finished stays as it was. Other imports are not affected.",
                self.job_title(),
                self.profile.label()
            )
        };
        match crate::ui_polish::confirm_window_with_labels(
            ctx,
            "Cancel import?",
            &body,
            "Keep Importing",
            "Cancel Import",
        ) {
            Some(true) => {
                self.confirm_cancel = false;
                self.cancel();
                self.cancelling = true;
            }
            Some(false) => self.confirm_cancel = false,
            None => {}
        }
    }
    fn push(&mut self, line: String) {
        // A wrapper may forward a telemetry line as a log message. Keep that
        // compatibility path out of the visible log too.
        if let Ok(event) = serde_json::from_str::<serde_json::Value>(line.trim())
            && event.get("event").and_then(serde_json::Value::as_str) == Some("script-progress")
        {
            self.scripts = Some(event);
            return;
        }
        // The view is capped for rendering; the full log is on disk.
        self.log_file_current = true;
        self.log_lines_total += 1;
        if self.logs.len() >= 1000 {
            self.logs.pop_front();
        }
        self.logs.push_back(line);
    }
    pub fn poll(&mut self) {
        while let Ok(message) = self.receiver.try_recv() {
            match message {
                Message::Scripts(value) => self.scripts = Some(value),
                Message::Started => {
                    self.scripts = None;
                    self.queued = false;
                    self.started = Some(std::time::Instant::now());
                    self.progress = 0.;
                }
                Message::ProgressUnknown => {
                    self.progress = f32::NAN;
                    self.started = Some(std::time::Instant::now());
                }
                Message::Progress(value) => {
                    // Sub-imports can restart their own progress counter. Re-estimate
                    // the current phase instead of carrying a stale rate across phases.
                    if self.progress.is_finite() && value + 0.01 < self.progress {
                        self.started = Some(std::time::Instant::now());
                    }
                    self.progress = value.clamp(0., 1.);
                }
                Message::Log(line) => self.push(line),
                Message::Warning(message) => self.warning = Some(message),
                Message::Folder(path) => {
                    self.picking = false;
                    if let Some(path) = path {
                        self.game = path;
                    }
                }
                Message::Finished(result) => {
                    self.running = false;
                    self.queued = false;
                    // Telemetry can carry a step tree; the capped log
                    // and final status are enough after completion.
                    self.scripts = None;
                    let _ = std::fs::remove_file(&self.cancel_file);
                    self.cancelling = false;
                    match result {
                        Ok(()) => self.ready = true,
                        Err(error) => self.error = Some(error),
                    }
                }
            }
        }
    }
    /// (bytes, seconds, any_unknown). Confirmation estimates count
    /// only missing prerequisites and requested/regenerated parts.
    fn estimate(&mut self) -> (f64, f64, bool) {
        let statuses = self.statuses();
        let mode = self.mode.clone();
        match &mode {
            ImportMode::Profile(_) => {
                let Some((action, plan)) = self.artifact_plan() else {
                    return (0., 0., true);
                };
                crate::map_imports::plan_estimate(
                    self.profile,
                    &plan,
                    &statuses,
                    &action,
                    self.mesh_depth_resolution,
                )
            }
            ImportMode::Full => {
                let Some((_, plan)) = self.artifact_plan() else {
                    return (0., 0., true);
                };
                let (artifact_bytes, artifact_seconds, unknown) = crate::map_imports::plan_estimate(
                    self.profile,
                    &plan,
                    &statuses,
                    "import",
                    self.mesh_depth_resolution,
                );
                let sections: Vec<_> = self.setup_sections.iter().map(String::as_str).collect();
                let (bytes, seconds) = crate::estimates::full_import(
                    &[(artifact_bytes, artifact_seconds)],
                    &sections,
                    self.below_zero(),
                );
                let unknown = unknown
                    || sections.iter().any(|key| {
                        crate::estimates::section_known(key, self.below_zero()).is_none()
                    });
                (bytes, seconds, unknown)
            }
            ImportMode::Section(key) => {
                if matches!(
                    key.as_str(),
                    "terrain" | "mesh3d" | "terrain-colours" | "map" | "all"
                ) {
                    let Some((_, plan)) = self.artifact_plan() else {
                        return (0., 0., true);
                    };
                    let (bytes, seconds, unknown) = crate::map_imports::plan_estimate(
                        self.profile,
                        &plan,
                        &statuses,
                        "import",
                        self.mesh_depth_resolution,
                    );
                    // The rest of the Map section has no measured
                    // centre of its own.
                    let unknown = unknown || matches!(key.as_str(), "map" | "all");
                    return (bytes, seconds, unknown);
                }
                match crate::estimates::section_known(key, self.below_zero()) {
                    Some((bytes, seconds)) => (bytes, seconds, false),
                    None => (0., 0., true),
                }
            }
            ImportMode::Encyclopedia => {
                let (bytes, seconds) = crate::estimates::section("encyclopedia", self.below_zero());
                (bytes, seconds, false)
            }
            ImportMode::Crafting => {
                let (bytes, seconds) = crate::estimates::section("crafting", self.below_zero());
                (bytes, seconds, false)
            }
            // Events total includes audio.
            ImportMode::Events => {
                let (bytes, seconds) = crate::estimates::section("events", self.below_zero());
                (bytes, seconds, false)
            }
        }
    }
    pub fn has_activity(&self) -> bool {
        self.running || !self.logs.is_empty() || self.error.is_some() || self.ready
    }
    fn job_title(&self) -> String {
        match &self.mode {
            ImportMode::Profile(request) => {
                let action = match request.action.as_str() {
                    "import" => "Import",
                    "reimport" => "Reimport",
                    "delete" => "Delete",
                    "generate" => "Generate",
                    other => other,
                };
                format!("{}, {action}", request.title())
            }
            ImportMode::Section(key) if key == "tools" => "Tools".into(),
            ImportMode::Section(key) => crate::data_manager::parts_for(self.profile)
                .into_iter()
                .find(|p| p.key == *key)
                .map(|p| p.label.clone())
                .unwrap_or_else(|| key.clone()),
            _ => self.mode.title().into(),
        }
    }
    pub fn label(&self) -> String {
        let title = self.job_title();
        let status = if self.running {
            if self.cancelled.load(Ordering::Acquire) {
                "Cancelling"
            } else if self.queued {
                "Queued"
            } else {
                "Importing"
            }
        } else if self.error.is_some() {
            "Stopped"
        } else {
            "Complete"
        };
        let eta = if self.running && !self.queued && self.progress.is_finite() {
            self.started
                .map(|t| format!(", {}", crate::estimates::remaining(t, self.progress)))
                .unwrap_or_default()
        } else {
            String::new()
        };
        format!("{status}, {} – {title}{eta}", self.profile.label())
    }
    /// Overall fraction from script telemetry, if any has arrived.
    pub(crate) fn overall_fraction(&self) -> Option<f32> {
        self.scripts
            .as_ref()
            .map(|v| (v["script_progress"].as_f64().unwrap_or(0.) as f32).clamp(0., 1.))
    }
    /// (label, state, fraction) per planned step from script telemetry.
    fn steps(&self) -> Vec<(String, String, f32)> {
        self.scripts
            .as_ref()
            .and_then(|v| v["steps"].as_array())
            .map(|steps| {
                steps
                    .iter()
                    .map(|step| {
                        (
                            step_label(step["name"].as_str().unwrap_or("")),
                            step["state"].as_str().unwrap_or("pending").to_owned(),
                            (step["fraction"].as_f64().unwrap_or(0.) as f32).clamp(0., 1.),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    pub(crate) fn eta_text(&self) -> String {
        match &self.scripts {
            Some(value) if self.overall_fraction().is_some_and(|f| f >= 1.) => "Complete".into(),
            Some(value) => value["remaining_seconds"]
                .as_f64()
                .filter(|s| s.is_finite())
                .map(|s| format!("~{} remaining", crate::estimates::time(s)))
                .unwrap_or_else(|| "Estimating time remaining…".into()),
            None => "Preparing…".into(),
        }
    }
    /// The one prominent bar: overall progress across every step.
    pub fn overall_progress_ui(&self, ui: &mut egui::Ui) {
        if !self.running && self.scripts.is_none() {
            return;
        }
        let steps = self.steps();
        let done = steps.iter().filter(|(_, state, _)| state == "done").count();
        ui.horizontal(|ui| {
            ui.strong("Overall Import");
            if !steps.is_empty() {
                ui.weak(format!(
                    "step {} of {}",
                    (done + 1).min(steps.len()),
                    steps.len()
                ));
            }
            // ETA only once telemetry exists; before that the bar row's
            // "Preparing…" already says it, and an untruncated right-to-left
            // label overflows narrow panels.
            if self.scripts.is_some() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let eta = self.eta_text();
                    ui.add(
                        egui::Label::new(egui::RichText::new(&eta).weak())
                            .truncate()
                            .halign(egui::Align::Max),
                    )
                    .hover_text_once(eta);
                });
            }
        });
        // Status text outside the bar: egui's animated bar paints its
        // spinner arc over in-bar text at low progress.
        let fraction = self.overall_fraction();
        let status = fraction.map_or_else(
            || "Preparing…".to_owned(),
            |fraction| format!("{}%", (fraction * 100.) as usize),
        );
        crate::ui_polish::bar_row(ui, None, fraction, &status, crate::ui_polish::BAR_HEIGHT_LG);
    }
    /// Per-step bars grouped by state: active steps get a labelled bar each,
    /// finished steps collapse to a checklist, pending steps are dimmed.
    fn steps_ui(&self, ui: &mut egui::Ui) {
        let steps = self.steps();
        if steps.is_empty() {
            return;
        }
        let done: Vec<_> = steps.iter().filter(|(_, s, _)| s == "done").collect();
        let active: Vec<_> = steps.iter().filter(|(_, s, _)| s == "active").collect();
        let pending: Vec<_> = steps.iter().filter(|(_, s, _)| s == "pending").collect();
        if !done.is_empty() {
            crate::ui_polish::collapsing_header(
                ui,
                &format!(
                    "{} step{} complete",
                    done.len(),
                    if done.len() == 1 { "" } else { "s" }
                ),
            )
            .show(ui, |ui| {
                for (label, _, _) in &done {
                    ui.weak(label.as_str());
                }
            });
        }
        for (label, _, fraction) in &active {
            crate::ui_polish::bar_row(
                ui,
                Some(label),
                Some(*fraction),
                &format!("{}%", (fraction * 100.) as usize),
                crate::ui_polish::BAR_HEIGHT,
            );
        }
        if self.error.is_some() && !pending.is_empty() {
            ui.colored_label(
                crate::ui_polish::RED(),
                format!(
                    "Import stopped – {} step{} did not run.",
                    pending.len(),
                    if pending.len() == 1 { "" } else { "s" }
                ),
            );
        } else if !pending.is_empty() {
            let names: Vec<_> = pending.iter().map(|(label, _, _)| label.as_str()).collect();
            let next = format!("Next: {}", names.join(", "));
            ui.add(egui::Label::new(egui::RichText::new(&next).weak()).truncate())
                .hover_text_once(next);
        }
    }
    /// Spinner with its own reserved square so it can never paint over text.
    fn spinner_row(&self, ui: &mut egui::Ui, text: &str) {
        crate::ui_polish::loading_row(ui, text);
    }
    /// The complete log for copying: the uncapped file once it belongs to
    /// this import, otherwise whatever the capped view holds.
    fn full_log_text(&self) -> String {
        if self.log_file_current
            && let Ok(text) = std::fs::read_to_string(&self.log_file)
            && !text.trim().is_empty()
        {
            return text.trim_end().to_owned();
        }
        self.logs.iter().cloned().collect::<Vec<_>>().join("\n")
    }
    /// Log fills whatever vertical space remains; sticks to the newest line.
    fn log_ui(&self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Import Log");
            if ui.small_button("Copy").clicked() {
                ui.ctx().copy_text(self.full_log_text());
            }
            if ui.small_button("Copy Path").clicked() {
                ui.ctx().copy_text(self.log_file.display().to_string());
            }
            if ui.small_button("Open Log Folder").clicked() {
                open_folder(&import_log_history_dir(&app_dir()));
            }
        });
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!(
                    "Latest log: {}  History: {}",
                    self.log_file.display(),
                    import_log_history_dir(&app_dir()).display()
                ))
                .small()
                .weak(),
            )
            .selectable(true),
        );
        if self.log_lines_total > self.logs.len() {
            ui.weak(format!(
                "Showing the latest {} of {} lines; Copy and the file have all of them.",
                self.logs.len(),
                self.log_lines_total
            ));
        }
        let height = ui.available_height().max(80.);
        crate::ui_polish::vertical_scroll_area()
            .id_salt("import_log")
            .max_height(height)
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                let width = ui.available_width().max(24.);
                ui.set_width(width);
                ui.set_max_width(width);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                for line in &self.logs {
                    ui.add(
                        egui::Label::new(egui::RichText::new(line).monospace())
                            .selectable(true)
                            .wrap(),
                    );
                }
            });
    }
    /// Full-panel view while an import runs (or after it ends with a log):
    /// overall bar, step bars, current operation, then the log taking the rest.
    fn progress_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        crate::ui_polish::page_header(ui, self.mode.title());
        if self.running {
            self.spinner_row(
                ui,
                if self.cancelling {
                    "Cancelling after the current tool step…"
                } else if self.queued {
                    "Queued – waiting for the current import."
                } else {
                    "Preparing local data. First import can take several minutes."
                },
            );
        } else if self.ready {
            ui.label("Import complete.");
        }
        if let Some(warning) = &self.warning {
            ui.colored_label(crate::ui_polish::GOLD(), warning);
        }
        ui.separator();
        self.overall_progress_ui(ui);
        ui.add_space(crate::ui_polish::SPACE_XS);
        self.steps_ui(ui);
        if self.running {
            ui.add_space(crate::ui_polish::SPACE_XS);
            // Fine-grained progress inside the current operation, distinct
            // from the per-step bars above.
            let fraction = self
                .progress
                .is_finite()
                .then(|| self.progress.clamp(0., 1.));
            let status = fraction.map_or_else(
                || "Working…".to_owned(),
                |fraction| format!("{}%", (fraction * 100.) as usize),
            );
            crate::ui_polish::bar_row(
                ui,
                Some("Current operation"),
                fraction,
                &status,
                crate::ui_polish::BAR_HEIGHT,
            );
            if let Some(message) = self.logs.back() {
                ui.add(egui::Label::new(message.as_str()).truncate())
                    .hover_text_once(message.as_str());
            }
            let cancel = ui.add_enabled(!self.cancelling, egui::Button::new("Cancel import"));
            if self.cancelling {
                cancel
                    .clone()
                    .disabled_hover_text_once("Cancellation already requested\u{2026}");
            }
            if cancel.clicked() {
                self.request_cancel();
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if let Some(error) = &self.error {
            crate::ui_polish::error_label(ui, error);
        }
        if !self.running && ui.button("Change Options").clicked() {
            self.show_options = true;
        }
        ui.separator();
        self.log_ui(ui);
    }
    pub fn footer(&self) -> (String, f32, String, String) {
        let label = self.label();
        let (status, info) = label.split_once(", ").unwrap_or((&label, ""));
        let info = info
            .split(", ~")
            .next()
            .unwrap_or(info)
            .split(", Estimating")
            .next()
            .unwrap_or(info)
            .to_owned();
        let info = if self.running {
            self.logs
                .back()
                .map(|message| format!("{info}, {message}"))
                .unwrap_or(info)
        } else {
            info
        };
        let remaining = if self.running && !self.queued {
            if self.progress.is_finite() {
                self.started
                    .map(|t| format!("Step: {}", crate::estimates::remaining(t, self.progress)))
                    .unwrap_or_default()
            } else {
                "Estimating…".into()
            }
        } else {
            String::new()
        };
        (
            status.into(),
            if self.running {
                self.progress
            } else if self.error.is_some() {
                0.
            } else {
                1.
            },
            info,
            remaining,
        )
    }
    pub fn ui(&mut self, ctx: &egui::Context) {
        if self.statuses_refreshing {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        self.poll();
        // A failed import stays on the progress view (error, stopped
        // steps, log) until the user chooses to change options; it
        // must not silently fall back to the options form.
        if self.running || ((!self.logs.is_empty() || self.error.is_some()) && !self.show_options) {
            egui::CentralPanel::default().show(ctx, |ui| {
                if ui.button("Back").clicked() {
                    self.back_requested = true;
                }
                ui.separator();
                self.progress_view(ui, ctx);
            });
            return;
        }
        // Options form: sticky header and footer around a dashboard
        // that scrolls only when the window or text size leaves too
        // little room. A map-import deletion never starts on entry:
        // the user confirms with the explicit Delete button in the
        // footer (Cancel is Back).
        let explicit_ready = self.mesh_depth_explicit()
            && self
                .artifact_plan()
                .is_some_and(|(_, plan)| plan.prerequisites.is_empty());
        egui::TopBottomPanel::top("setup-header").show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = crate::ui_polish::SPACE_XS;
            ui.horizontal_wrapped(|ui| {
                if ui.button("Back").clicked() {
                    self.back_requested = true;
                }
                // Extend, not the wrapping heading: a wrap-mode
                // label in a wrapped row allocates the full row
                // width and paints over the Back button.
                ui.add(
                    egui::Label::new(egui::RichText::new(self.mode.title()).heading())
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
                if matches!(self.mode, ImportMode::Full)
                    && !self.running
                    && ui.button("Reset Defaults").clicked()
                {
                    self.selection = atlas_core::map_artifacts::Selection::fresh(self.profile);
                    self.setup_sections = crate::data_manager::default_setup_sections(self.profile);
                    self.save_selection();
                }
            });
            if !explicit_ready {
                ui.add_enabled_ui(!self.running, |ui| {
                    // Label inline when wide; stacked above the
                    // field when narrow so the field keeps room.
                    let inline_label = ui.available_width() >= 760.0;
                    if !inline_label {
                        ui.label(format!("{} installation", self.profile.label()));
                    }
                    ui.horizontal(|ui| {
                        if inline_label {
                            ui.label(format!("{} installation", self.profile.label()));
                        }
                        let reserved = crate::ui_polish::button_width(ui, "Choose Folder…")
                            + ui.spacing().item_spacing.x;
                        crate::ui_polish::path_field(
                            ui,
                            &mut self.game,
                            reserved,
                            Some("Game installation folder or game application"),
                        );
                        let browse =
                            ui.add_enabled(!self.picking, egui::Button::new("Choose Folder…"));
                        if self.picking {
                            browse
                                .clone()
                                .disabled_hover_text_once("A folder picker is already open.");
                        } else if browse.clicked() {
                            self.picking = true;
                            let tx = self.sender.clone();
                            let ctx = ctx.clone();
                            thread::spawn(move || {
                                let _ = tx.send(Message::Folder(
                                    crate::dialogs::pick(crate::dialogs::Kind::GameFolder)
                                        .ok()
                                        .flatten(),
                                ));
                                ctx.request_repaint();
                            });
                        }
                    });
                });
            }
            crate::ui_polish::path_label(
                ui,
                &format!(
                    "Imported data folder: {}",
                    crate::storage::data_dir_for(self.profile).display()
                ),
            );
        });
        egui::TopBottomPanel::bottom("setup-footer").show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = crate::ui_polish::SPACE_XS;
            // Reserve the floating game switcher's corner so it can
            // never cover the Import button or Tool Locations.
            let width = (ui.available_width()
                - crate::game_profile::switcher_width())
            .max(24.0);
            ui.allocate_ui_with_layout(
                egui::vec2(width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(width);
                    if let Some(error) = &self.error {
                        crate::ui_polish::error_label(ui, error);
                    }
                    ui.add_enabled_ui(!self.running, |ui| {
                        let action = match &self.mode {
                            ImportMode::Profile(request) if request.action == "delete" => {
                                "Delete Map Data\u{2026}"
                            }
                            ImportMode::Profile(request) if request.action == "generate" => {
                                "Generate Mesh Depth"
                            }
                            ImportMode::Profile(request) if request.action == "reimport" => {
                                "Reimport Map Data"
                            }
                            ImportMode::Profile(_) => "Import Map Data",
                            ImportMode::Section(key)
                                if crate::import_failures::failed_in_state(
                                    &self.state_dir(),
                                    key,
                                ) =>
                            {
                                "Import"
                            }
                            _ => "Import Data",
                        };
                        let (bytes, seconds, unknown) = self.estimate();
                        let deleting = matches!(
                            &self.mode,
                            ImportMode::Profile(request) if request.action == "delete"
                        );
                        let mut start_clicked = false;
                        ui.horizontal_wrapped(|ui| {
                            if !explicit_ready {
                                ui.checkbox(
                                    &mut self.download,
                                    "Download missing extraction tools and prepare a private Python environment",
                                );
                            }
                            let start = if deleting {
                                ui.add(crate::ui_polish::danger_button(action))
                            } else {
                                ui.button(action)
                            };
                            start_clicked = start.clicked();
                            if !deleting {
                                let estimate = if bytes == 0. && seconds == 0. && unknown {
                                    "Unknown Size And Time".to_owned()
                                } else if unknown {
                                    format!(
                                        "{}, Some Estimates Unknown",
                                        crate::estimates::total_estimate(bytes, seconds)
                                    )
                                } else {
                                    crate::estimates::total_estimate(bytes, seconds)
                                };
                                // Extend so the label takes its text
                                // width in the wrapped row instead of
                                // the full row width over the controls.
                                ui.add(
                                    egui::Label::new(egui::RichText::new(estimate).weak())
                                        .wrap_mode(egui::TextWrapMode::Extend),
                                );
                            }
                        });
                        if !explicit_ready {
                            crate::ui_polish::collapsing_header(ui, "Tool Locations").show(
                                ui,
                                |ui| {
                                    ui.label("Leave AssetStudio and .NET blank to use the private tools cache or an installed runtime.");
                                    // Explicit measured label column, not a Grid:
                                    // grid columns bootstrap from the previous
                                    // frame and collapsed to per-character wrapping
                                    // inside the wrap-mode scroll area.
                                    let label_width =
                                        ["Python", "AssetStudio CLI DLL", ".NET executable"]
                                            .iter()
                                            .map(|label| {
                                                crate::ui_polish::text_width(ui, label)
                                            })
                                            .fold(0.0_f32, f32::max)
                                            + crate::ui_polish::SPACE_MD;
                                    crate::ui_polish::labelled_path_field(
                                        ui,
                                        "Python",
                                        label_width,
                                        &mut self.python,
                                    );
                                    crate::ui_polish::labelled_path_field(
                                        ui,
                                        "AssetStudio CLI DLL",
                                        label_width,
                                        &mut self.assetstudio,
                                    );
                                    crate::ui_polish::labelled_path_field(
                                        ui,
                                        ".NET executable",
                                        label_width,
                                        &mut self.dotnet,
                                    );
                                },
                            );
                        }
                        if start_clicked {
                            if deleting {
                                self.confirm_delete = true;
                            } else {
                                self.start(ctx);
                            }
                        }
                        if self.confirm_delete {
                            let plan = self.artifact_plan();
                            let confirm_title =
                                format!("{} – {}", self.profile.label(), self.job_title());
                            let mut confirmed = false;
                            let mut cancelled = false;
                            crate::ui_polish::dialog_window(
                                ctx,
                                "Delete Map Data?",
                                None,
                                crate::ui_polish::DialogOptions::default().anchor_center(),
                                |ui| {
                                    ui.label(confirm_title.clone());
                                    if let Some((plan_action, plan)) = &plan {
                                        for line in
                                            crate::map_imports::plan_lines(plan, plan_action)
                                        {
                                            ui.label(line);
                                        }
                                    }
                                    ui.colored_label(crate::ui_polish::RED(), "Only The Selected Artifacts Are Deleted. Dependents Are Kept And Become Unavailable.");
                                    crate::ui_polish::button_group(ui, |ui| {
                                        if ui.button("Cancel").clicked() {
                                            cancelled = true;
                                        }
                                        let confirm = ui.add(
                                            crate::ui_polish::danger_button("Delete Map Data"),
                                        );
                                        if confirm.clicked() {
                                            confirmed = true;
                                        }
                                    });
                                },
                            );
                            if confirmed {
                                self.confirm_delete = false;
                                self.start(ctx);
                            } else if cancelled {
                                self.confirm_delete = false;
                            }
                        }
                    });
                },
            );
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = crate::ui_polish::SPACE_XS;
            crate::ui_polish::dashboard_scroll(ui, "setup-options-scroll", |ui| {
                ui.add_enabled_ui(!self.running, |ui| {
                    if matches!(self.mode, ImportMode::Full) {
                        self.full_dashboard(ui, ctx);
                    } else {
                        // Other modes keep the reading column.
                        let width = ui
                            .available_width()
                            .min(crate::ui_polish::READING_MAX_WIDTH);
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(width);
                                if matches!(&self.mode, ImportMode::Section(key) if ["terrain", "mesh3d", "terrain-colours", "map", "all"].contains(&key.as_str())) {
                                    crate::ui_polish::labelled_combo_box(
                                        ui,
                                        "Terrain Source",
                                        if self.terrain_full {
                                            "Full Terrain"
                                        } else {
                                            "Mini2 Scanner"
                                        },
                                        |ui| {
                                            if self.profile.capabilities().scanner_terrain {
                                                ui.selectable_value(
                                                    &mut self.terrain_full,
                                                    false,
                                                    "Mini2 Scanner",
                                                );
                                            }
                                            ui.selectable_value(
                                                &mut self.terrain_full,
                                                true,
                                                "Full Terrain",
                                            );
                                        },
                                    );
                                    crate::ui_polish::labelled_combo_box(
                                        ui,
                                        "Terrain Detail",
                                        match self.terrain_resolution {
                                            4096 => "1 m",
                                            2048 => "2 m",
                                            _ => "4 m",
                                        },
                                        |ui| {
                                            ui.selectable_value(
                                                &mut self.terrain_resolution,
                                                1024,
                                                "4 m, 1024 × 1024",
                                            );
                                            ui.selectable_value(
                                                &mut self.terrain_resolution,
                                                2048,
                                                "2 m, 2048 × 2048",
                                            );
                                            ui.selectable_value(
                                                &mut self.terrain_resolution,
                                                4096,
                                                "1 m, 4096 × 4096",
                                            );
                                        },
                                    );
                                }
                                self.mesh_depth_controls(ui);
                                let deleting = matches!(
                                    &self.mode,
                                    ImportMode::Profile(request)
                                        if request.action == "delete"
                                );
                                if deleting
                                    && let Some((plan_action, plan)) = self.artifact_plan()
                                {
                                    for line in
                                        crate::map_imports::plan_lines(&plan, &plan_action)
                                    {
                                        ui.label(line);
                                    }
                                }
                                if deleting {
                                    ui.colored_label(crate::ui_polish::RED(), "Only The Selected Artifacts Are Deleted. Dependents Are Kept.");
                                }
                            },
                        );
                    }
                });
                if !self.logs.is_empty() {
                    self.log_ui(ui);
                }
            });
        });
    }

    /// Advanced Setup dashboard: Map Data in the left column,
    /// ordinary groups and collapsed Unfinished in the right, so
    /// every checkbox, status and estimate is visible without
    /// scrolling at normal window sizes. Narrow widths stack Map
    /// Data above the groups and the dashboard scrolls.
    fn full_dashboard(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        crate::map_imports::trigger_migration(
            ctx,
            self.profile,
            &crate::storage::data_dir_for(self.profile),
        );
        let statuses = self.statuses();
        let section_statuses = crate::data_manager::section_statuses_cached(
            self.profile,
            &crate::storage::data_dir_for(self.profile),
        );
        let map_extras: Vec<_> = crate::data_manager::setup_parts(self.profile)
            .into_iter()
            .filter(|part| {
                part.group == "Map"
                    && part.key != "world"
                    && !crate::data_manager::is_unfinished_part(&part.key)
            })
            .collect();
        let available = ui.available_width();
        let gap = crate::ui_polish::SPACE_MD;
        let two_columns = available >= 1100.0;
        let left_width = if two_columns {
            (available - gap) * 0.57
        } else {
            available
        };
        let right_width = if two_columns {
            available - gap - left_width
        } else {
            available
        };
        // Right-column groups use one section column; stacked at
        // narrow widths they use two where they fit.
        let group_columns = if two_columns { 1 } else { 2 };
        let mut world_selected = self.setup_sections.contains("world");
        let profile = self.profile;
        let mut changed = false;
        let mut render_map = |setup: &mut Self, ui: &mut egui::Ui| {
            changed = crate::map_imports::selection_controls(
                ui,
                setup.profile,
                Some(&statuses),
                &mut setup.selection,
                setup.mesh_depth_feature,
                setup.mesh_depth_resolution,
                Some((&mut world_selected, section_statuses.get("world").copied())),
                |ui| {
                    Self::section_rows(
                        &mut setup.setup_sections,
                        profile,
                        ui,
                        &map_extras,
                        &section_statuses,
                        2,
                    )
                },
            );
        };
        let render_groups = |setup: &mut Self, ui: &mut egui::Ui| {
            for (group, title) in [
                ("Encyclopedia", "Encyclopedia"),
                ("Crafting", "Crafting"),
                ("Events", "Events"),
                ("Base Planning", "Base Planning"),
                ("Planning", "Tools"),
            ] {
                setup.section_group(ui, group, title, &section_statuses, group_columns);
            }
            setup.unfinished_group(ui, &section_statuses, &statuses, group_columns);
        };
        if two_columns {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.allocate_ui_with_layout(
                    egui::vec2(left_width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(left_width);
                        render_map(self, ui);
                    },
                );
                ui.add_space(gap);
                ui.allocate_ui_with_layout(
                    egui::vec2(right_width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(right_width);
                        render_groups(self, ui);
                    },
                );
            });
        } else {
            render_map(self, ui);
            render_groups(self, ui);
        }
        // Objects and Biomes is the visible prerequisite for Grids
        // and Mesh: checking either auto-checks it, unchecking it
        // unchecks them and their dependents.
        if world_selected != self.setup_sections.contains("world") {
            crate::data_manager::toggle_setup_section(
                &mut self.setup_sections,
                self.profile,
                "world",
                world_selected,
            );
            if !world_selected {
                self.selection.grids.clear();
                self.selection.meshes.clear();
                self.selection.mappings.clear();
                self.selection.mesh_depth.clear();
            }
        }
        if (!self.selection.grids.is_empty() || !self.selection.meshes.is_empty())
            && !self.setup_sections.contains("world")
        {
            self.setup_sections.insert("world".into());
        }
        if changed {
            self.save_selection();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dataset_readiness_states() {
        let root = std::env::temp_dir().join(format!(
            "atlas-readiness-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let game = crate::game_profile::Game::Subnautica;
        assert_eq!(dataset_readiness(&root, game), DatasetReadiness::Missing);
        std::fs::write(root.join("manifest.json"), "{corrupt").unwrap();
        assert!(matches!(
            dataset_readiness(&root, game),
            DatasetReadiness::Repair(_)
        ));
        std::fs::write(root.join("manifest.json"), r#"{"game_id":"below-zero"}"#).unwrap();
        assert!(matches!(
            dataset_readiness(&root, game),
            DatasetReadiness::Repair(_)
        ));
        std::fs::write(root.join("manifest.json"), r#"{"game_id":"subnautica"}"#).unwrap();
        // Missing metadata is repair, not ready.
        assert!(matches!(
            dataset_readiness(&root, game),
            DatasetReadiness::Repair(_)
        ));
        std::fs::write(root.join("metadata.json"), "{}").unwrap();
        assert_eq!(dataset_readiness(&root, game), DatasetReadiness::Ready);
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn fresh_selection_defaults_to_full_terrain_1m_artifacts() {
        let selection =
            atlas_core::map_artifacts::Selection::fresh(crate::game_profile::Game::Subnautica);
        assert!(selection.grids.contains("full-1m"));
        assert!(selection.meshes.contains("full-1m"));
        assert!(selection.palette);
        assert!(selection.mappings.contains("full-1m"));
        assert!(selection.mesh_depth.is_empty());
    }
    #[test]
    fn terrain_detail_is_available_for_full_and_terrain_imports_only() {
        for (mode, visible, source_visible) in [
            (ImportMode::Full, false, false),
            (ImportMode::Section("terrain".into()), true, true),
            (ImportMode::Section("mesh3d".into()), true, true),
            (ImportMode::Crafting, false, false),
            (
                ImportMode::Profile(crate::map_imports::Request::new(
                    "import",
                    vec![atlas_core::map_artifacts::ArtifactRef::mesh("mini2-1m")],
                )),
                false,
                false,
            ),
        ] {
            let mut setup = Setup::first_import(None);
            setup.mode = mode;
            let ctx = egui::Context::default();
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1450.0, 930.0),
                    )),
                    ..Default::default()
                },
                |ctx| setup.ui(ctx),
            );
            let found = output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Terrain Detail"));
            assert_eq!(found, visible);
            let source_found = output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Terrain Source"));
            assert_eq!(source_found, source_visible);
            assert!(!setup.terrain_full);
            assert_eq!(setup.terrain_resolution, 2048);
        }
    }

    #[test]
    fn advanced_setup_matches_import_data_catalogue() {
        for game in [
            crate::game_profile::Game::Subnautica,
            crate::game_profile::Game::BelowZero,
        ] {
            let import_data: std::collections::BTreeSet<_> = crate::data_manager::parts_for(game)
                .into_iter()
                .map(|part| part.key.clone())
                .collect();
            let setup: std::collections::BTreeSet<_> = crate::data_manager::setup_parts(game)
                .into_iter()
                .map(|part| part.key.clone())
                .collect();
            // Parity: setup covers every Import Data part, with
            // terrain/mesh/textures represented by Map Data.
            assert_eq!(
                import_data.difference(&setup).cloned().collect::<Vec<_>>(),
                vec!["mesh3d", "terrain", "terrain-colours"]
            );
            let defaults = crate::data_manager::default_setup_sections(game);
            for part in crate::data_manager::setup_parts(game) {
                assert_eq!(
                    defaults.contains(&part.key),
                    crate::data_manager::setup_part_default(&part.key),
                    "{}",
                    part.key
                );
            }
            assert!(defaults.contains("world"));
            assert!(!defaults.contains("fragment-models"));
            if game == crate::game_profile::Game::BelowZero {
                assert!(!setup.contains("aurora-models"));
                assert!(!setup.contains("lifepod"));
            }
        }
        // Dependency toggling is visible and transitive.
        let game = crate::game_profile::Game::Subnautica;
        let mut selected = std::collections::BTreeSet::new();
        crate::data_manager::toggle_setup_section(&mut selected, game, "field-guide", true);
        for key in ["field-guide", "encyclopedia-details", "planning", "world"] {
            assert!(selected.contains(key), "{key}");
        }
        crate::data_manager::toggle_setup_section(&mut selected, game, "world", false);
        assert!(!selected.contains("field-guide"));
        assert!(!selected.contains("encyclopedia-details"));
        // Legacy grouped selections expand to exact parts.
        let expanded = crate::data_manager::expand_setup_sections(
            game,
            ["encyclopedia".into(), "crafting".into(), "events".into()],
        );
        assert_eq!(expanded.len(), 7);
        assert!(expanded.contains("encyclopedia-details"));
        assert!(expanded.contains("icons"));
        assert!(expanded.contains("audio"));
    }

    #[test]
    fn first_import_shows_advanced_setup_groups() {
        let render = |setup: &mut Setup| {
            let ctx = egui::Context::default();
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1450.0, 4000.0),
                    )),
                    ..Default::default()
                },
                |ctx| setup.ui(ctx),
            );
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut setup = Setup::first_import(None);
        assert_eq!(
            setup.setup_sections,
            crate::data_manager::default_setup_sections(setup.profile)
        );
        let labels = render(&mut setup);
        for label in [
            "Objects and Biomes",
            "Texture Palette",
            "Item Properties and Filters",
            "PDA, Databox, Tablet and Other Sites",
            "Entries",
            "Statistics and Acquisition Rules",
            "Recipes",
            "Item Icons",
            "Event and Radio Entries",
            "Event Audio and Music",
            "Builder Catalogue, Placement Rules and Models",
            "Blueprint, Scanner, Temperature, Fuel and Command Rules",
            "Farming, Food and Resource Renewal",
        ] {
            assert!(labels.iter().any(|shown| shown == label), "{label}");
        }
    }

    #[test]
    fn mesh_depth_import_controls_are_gated_and_default_to_8192() {
        let render = |setup: &mut Setup| {
            let ctx = egui::Context::default();
            // Three frames: sticky header/footer panel heights
            // settle on the second frame.
            let mut output = None;
            for _ in 0..3 {
                output = Some(ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1450.0, 2400.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| setup.ui(ctx),
                ));
            }
            output
                .unwrap()
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut setup = Setup::first_import(None);
        setup.selection.mesh_depth.clear();
        setup.mesh_depth_resolution = crate::mesh_depth::DEFAULT_RESOLUTION;
        setup.mesh_depth_memory_mb = crate::mesh_depth::DEFAULT_MEMORY_MB;
        // Feature off: no import controls and no generation snapshot,
        // even if the opt-in was saved earlier.
        setup.mesh_depth_feature = false;
        setup.selection.mesh_depth.insert("full-1m".into());
        assert!(!render(&mut setup).iter().any(|label| label == "Mesh Depth"));
        assert!(setup.mesh_depth_snapshot().is_none());
        // Feature on: Mesh Depth lives in the collapsed Unfinished
        // group, defaults 8192 and 1024 MB.
        setup.mesh_depth_feature = true;
        setup.selection.mesh_depth.clear();
        let labels = render(&mut setup);
        assert!(
            labels
                .iter()
                .any(|label| label.starts_with("Unfinished – 0 Selected")),
            "{labels:?}"
        );
        assert!(setup.mesh_depth_snapshot().is_none());
        setup.selection.mesh_depth.insert("full-1m".into());
        let snapshot = setup.mesh_depth_snapshot().unwrap();
        assert_eq!(snapshot.resolution, 8192);
        assert_eq!(snapshot.memory_mb, 1024);
        // Explicit generation auto-includes missing prerequisites;
        // with none imported here, the game folder is required.
        let mut explicit = Setup::profile_import(crate::map_imports::Request::new(
            "generate",
            vec![atlas_core::map_artifacts::ArtifactRef::mesh_depth(
                "full-1m", "full-1m",
            )],
        ));
        explicit.mesh_depth_feature = true;
        explicit.selection.mesh_depth.clear();
        explicit.mesh_depth_resolution = 4096;
        assert!(explicit.mesh_depth_snapshot().is_some());
        assert!(explicit.label().contains("Mesh Depth"));
        let labels = render(&mut explicit);
        assert!(labels.iter().any(|label| label == "Generate Mesh Depth"));
        assert!(labels.iter().any(|label| label == "Choose Folder…"));
        let (bytes, seconds, _) = explicit.estimate();
        let (sidecar_bytes, sidecar_seconds) = crate::estimates::mesh_depth(4096);
        assert!(bytes >= sidecar_bytes && seconds >= sidecar_seconds);
    }
    #[test]
    fn map_import_delete_waits_for_explicit_confirmation() {
        let mut setup = Setup::profile_import(crate::map_imports::Request::new(
            "delete",
            vec![atlas_core::map_artifacts::ArtifactRef::mesh("mini2-1m")],
        ));
        let ctx = egui::Context::default();
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1450.0, 930.0),
                    )),
                    ..Default::default()
                },
                |ctx| setup.ui(ctx),
            ));
        }
        // Entering the page must not start the deletion silently; the
        // explicit Delete button is the confirmation.
        assert!(!setup.running);
        assert!(output.unwrap().shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::Text(text) if text.galley.text() == "Delete Map Data\u{2026}"
        )));
        assert!(!setup.confirm_delete);
    }
    #[test]
    fn map_import_starts_without_confirmation_or_plan_list() {
        let mut request = crate::map_imports::Request::new(
            "reimport",
            vec![atlas_core::map_artifacts::ArtifactRef::mesh("full-1m")],
        );
        request.regenerate_dependents = false;
        let mut setup = Setup::profile_import(request);
        setup.game = "/definitely/missing/atlas-game".into();
        let ctx = egui::Context::default();
        let render = |setup: &mut Setup, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1450.0, 930.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| setup.ui(ctx),
            )
        };
        let output = render(&mut setup, vec![]);
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(labels.iter().any(|label| label == "Reimport Map Data"));
        assert!(!labels.iter().any(|label| {
            label == "Confirm Import"
                || label == "Regenerate Dependents"
                || label.starts_with("Import: ")
                || label.starts_with("Reimport: ")
        }));
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Reimport Map Data" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap();
        render(
            &mut setup,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        render(
            &mut setup,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        // The invalid game path fails inside start() immediately;
        // no confirmation state intervenes, and dependent
        // regeneration has been forced on.
        assert!(setup.error.is_some());
        assert!(!setup.confirm_delete);
        assert!(setup.regenerate_dependents);
        assert!(matches!(
            &setup.mode,
            ImportMode::Profile(request) if request.regenerate_dependents
        ));
    }
    #[test]
    fn initial_checklist_mesh_texture_dependency_is_interactive() {
        let mut setup = Setup::first_import(None);
        // Seed the fresh-install selection explicitly: Setup::first_import
        // reads the saved selection from the real state folder, and
        // ambient state on the test machine must not decide this.
        setup.selection = atlas_core::map_artifacts::Selection::from_legacy(
            &["mini2-2m".into()].into_iter().collect(),
            &["mini2-2m".into()].into_iter().collect(),
        );
        let ctx = egui::Context::default();
        let render = |setup: &mut Setup, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1500., 2400.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| setup.ui(ctx),
            )
        };
        render(&mut setup, vec![]);
        let output = render(&mut setup, vec![]);
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => {
                    Some((t.galley.text().to_owned(), t.pos + t.galley.size() * 0.5))
                }
                _ => None,
            })
            .collect();
        assert!(!labels.iter().any(|(s, _)| s == "Terrain Source"
            || s == "Terrain Detail"
            || s == "Show Map Imports"));
        assert!(labels.iter().any(|(s, _)| s == "Map Data"));
        assert!(labels.iter().any(|(s, _)| s == "Texture Palette"));
        assert!(labels.iter().any(|(s, _)| s == "Terrain Grids"));
        assert!(labels.iter().any(|(s, _)| s == "Terrain Mesh"));
        assert!(labels.iter().any(|(s, _)| s == "Texture Mapping"));
        // Detail labels repeat across table columns; pick the
        // occurrence in the requested column of the first source row.
        let click = |setup: &mut Setup, label: &str, column: usize| {
            let output = render(setup, vec![]);
            let mut positions: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .collect();
            positions.sort_by(|a, b| {
                a.y.partial_cmp(&b.y)
                    .unwrap()
                    .then(a.x.partial_cmp(&b.x).unwrap())
            });
            let first_row_y = positions.first().unwrap().y;
            let pos = positions
                .into_iter()
                .filter(|pos| (pos.y - first_row_y).abs() < 2.0)
                .nth(column)
                .unwrap();
            render(
                setup,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            render(
                setup,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        };
        assert!(!setup.selection.meshes.contains("mini2-4m"));
        click(&mut setup, "4 m", 2);
        assert!(setup.selection.meshes.contains("mini2-4m"));
        assert!(setup.selection.mappings.contains("mini2-4m"));
        assert!(setup.selection.palette);
        click(&mut setup, "4 m", 1);
        assert!(!setup.selection.meshes.contains("mini2-4m"));
        assert!(!setup.selection.mappings.contains("mini2-4m"));
        assert!(setup.selection.meshes.contains("mini2-2m"));
        assert!(setup.selection.mappings.contains("mini2-2m"));
    }
    #[test]
    fn profile_requests_have_exact_cli_and_preserve_core_reload_boundary() {
        let request = crate::map_imports::Request::new(
            "reimport",
            vec![atlas_core::map_artifacts::ArtifactRef::mapping(
                "full-quarter",
            )],
        );
        let setup = Setup::profile_import(request.clone());
        assert!(!setup.changes_map());
        assert_eq!(setup.changed_profile().as_deref(), Some("full-quarter"));
        let mut command = crate::process::command("python");
        profile_arguments(&mut command, &request);
        let args: Vec<_> = command
            .get_args()
            .map(|v| v.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "--map-artifacts");
        let spec: serde_json::Value = serde_json::from_str(&args[1]).unwrap();
        assert_eq!(spec["action"], "reimport");
        assert_eq!(spec["regenerate_dependents"], true);
        assert_eq!(spec["artifacts"][0]["kind"], "mapping");
        assert_eq!(spec["artifacts"][0]["id"], "full-quarter");
    }
    #[test]
    fn setup_identity_is_independent_of_active_game() {
        let setup = Setup::first_import_for(crate::game_profile::Game::BelowZero, None);
        assert_eq!(setup.profile(), crate::game_profile::Game::BelowZero);
        assert!(setup.below_zero());
        assert!(setup.label().contains("Below Zero"));
        assert!(
            setup
                .state_dir()
                .ends_with(std::path::Path::new("games/below-zero"))
        );
    }
    #[test]
    fn setup_progress_channel_is_bounded() {
        let mut setup = Setup::first_import(None);
        setup.running = true;
        for index in 0..300 {
            let _ = setup.sender.try_send(Message::Log(format!("line {index}")));
        }
        setup.poll();
        assert!(setup.logs.len() <= 256);
        setup.sender.send(Message::Finished(Ok(()))).unwrap();
        setup.poll();
        assert!(setup.ready);
        assert!(setup.scripts.is_none());
    }
    #[test]
    fn setup_receives_progress_and_errors_without_loading_a_map() {
        let ctx = egui::Context::default();
        let mut setup = Setup::first_import(None);
        setup.running = true;
        setup
            .sender
            .send(Message::Log("Reading local game files".into()))
            .unwrap();
        setup
            .sender
            .send(Message::Finished(Err("Missing game files".into())))
            .unwrap();
        let _ = ctx.run(egui::RawInput::default(), |ctx| setup.ui(ctx));
        assert!(!setup.ready);
        assert!(!setup.running);
        assert_eq!(setup.error.as_deref(), Some("Missing game files"));
        assert_eq!(setup.logs.back().unwrap(), "Reading local game files");
        for _ in 0..1200 {
            setup.push("progress".into());
        }
        assert_eq!(setup.logs.len(), 1000);
    }
    #[test]
    fn resolves_installation_root_and_direct_data_folder() {
        let root = std::env::temp_dir().join(format!("atlas-layout-test-{}", std::process::id()));
        let data = root.join("Subnautica_Data");
        std::fs::create_dir_all(data.join("Managed")).unwrap();
        std::fs::create_dir_all(data.join("StreamingAssets/SNUnmanagedData")).unwrap();
        std::fs::create_dir_all(data.join("StreamingAssets/SNUnmanagedData/Build18")).unwrap();
        std::fs::write(
            data.join("StreamingAssets/SNUnmanagedData/Build18/biomeMap.bin"),
            [],
        )
        .unwrap();
        std::fs::write(data.join("Managed/Assembly-CSharp.dll"), []).unwrap();
        std::fs::write(data.join("StreamingAssets/SNUnmanagedData/prefabs.db"), []).unwrap();
        assert_eq!(normalize_game(&root).unwrap(), data);
        assert_eq!(normalize_game(&data).unwrap(), data);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn wrong_directory_has_actionable_error() {
        assert!(normalize_game(&std::env::temp_dir().join("atlas-no-game-here")).is_err());
    }
    fn write_required_resources(root: &Path) {
        for relative in REQUIRED_RESOURCES {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, []).unwrap();
        }
    }
    fn resource_fixture(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("atlas-resources-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write_required_resources(&root);
        root
    }
    #[test]
    fn source_binary_finds_checkout_after_it_is_renamed() {
        // Built in a temporary clone, then the whole checkout moved:
        // the compile-time manifest path no longer exists, but the
        // executable still sits under the renamed checkout's target/.
        let checkout = resource_fixture("renamed-checkout");
        let exe = checkout.join("target/fast/atlas");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, []).unwrap();
        let stale_manifest = checkout.with_file_name("atlas-new-temporary");
        assert_eq!(
            resources_from(None, Some(exe), None, stale_manifest, false),
            checkout.canonicalize().unwrap()
        );
        std::fs::remove_dir_all(checkout).unwrap();
    }
    #[test]
    fn packaged_binary_finds_bundled_resources() {
        let package =
            std::env::temp_dir().join(format!("atlas-resources-package-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&package);
        let resources = package.join("resources/atlas-distribution");
        write_required_resources(&resources);
        let exe = package.join("Atlas");
        std::fs::write(&exe, []).unwrap();
        assert_eq!(
            resources_from(
                None,
                Some(exe),
                None,
                package.join("missing-manifest"),
                false
            ),
            resources.canonicalize().unwrap()
        );
        std::fs::remove_dir_all(package).unwrap();
    }
    #[test]
    fn stale_explicit_resources_fall_back_to_checkout() {
        let checkout = resource_fixture("stale-explicit");
        let exe = checkout.join("target/release/atlas");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, []).unwrap();
        assert_eq!(
            resources_from(
                Some(checkout.join("gone")),
                Some(exe),
                None,
                checkout.join("also-gone"),
                false
            ),
            checkout.canonicalize().unwrap()
        );
        std::fs::remove_dir_all(checkout).unwrap();
    }
    #[test]
    fn current_directory_resources_need_the_dev_gate() {
        let checkout = resource_fixture("cwd-gate");
        let manifest = checkout.join("missing-manifest");
        assert_eq!(
            resources_from(None, None, Some(checkout.clone()), manifest.clone(), false),
            manifest
        );
        assert_eq!(
            resources_from(None, None, Some(checkout.clone()), manifest, true),
            checkout.canonicalize().unwrap()
        );
        std::fs::remove_dir_all(checkout).unwrap();
    }
    #[test]
    fn incomplete_resource_root_is_rejected() {
        let root = resource_fixture("incomplete");
        std::fs::remove_file(root.join("tools/extract_events.py")).unwrap();
        assert!(!has_importer_resources(&root));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn symlinked_resource_script_is_rejected() {
        let root = resource_fixture("symlinked-script");
        let script = root.join("importer/import_game.py");
        std::fs::remove_file(&script).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", &script).unwrap();
        assert!(!has_importer_resources(&root));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn helper_lines_are_bounded_and_truncation_is_visible() {
        let mut input = vec![b'x'; runner::MAX_HELPER_LINE_BYTES + 100];
        input.extend_from_slice(b"\nnext\n");
        let lines: Vec<_> = read_lines_lossy(std::io::Cursor::new(input))
            .into_iter()
            .collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("[Atlas: line truncated]"));
        assert!(lines[0].len() < runner::MAX_HELPER_LINE_BYTES + 64);
        assert_eq!(lines[1], "next");
    }
    #[test]
    fn bootstrap_ready_rejects_config_outside_tools_and_foreign_python() {
        let home =
            std::env::temp_dir().join(format!("atlas-bootstrap-validation-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("tools")).unwrap();
        let outside = home.join("tool-config.json");
        std::fs::write(&outside, "{}").unwrap();
        let ready = serde_json::json!({
            "event": "ready",
            "config_path": outside,
            "python": "python3"
        });
        assert!(validate_bootstrap_ready(&ready, &home, &home, "python3").is_err());
        let config = home.join("tools/tool-config.json");
        std::fs::write(&config, r#"{"python":"/bin/sh"}"#).unwrap();
        let ready = serde_json::json!({
            "event": "ready",
            "config_path": config,
            "python": "/bin/sh"
        });
        assert!(validate_bootstrap_ready(&ready, &home, &home, "python3").is_err());
        std::fs::remove_dir_all(home).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn bootstrap_ready_accepts_only_the_app_private_venv_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!(
            "atlas-bootstrap-venv-validation-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("atlas-data");
        let tools = home.join("tools");
        let venv = tools.join("python-env");
        std::fs::create_dir_all(venv.join("bin")).unwrap();
        std::fs::write(venv.join("pyvenv.cfg"), "home = /outside\n").unwrap();
        // The base interpreter lives outside Atlas, exactly as a
        // macOS venv's bin/python symlink target does.
        let outside = base.join("system-python");
        std::fs::write(&outside, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o755)).unwrap();
        let venv_python = venv.join("bin/python");
        std::os::unix::fs::symlink(&outside, &venv_python).unwrap();
        let config = tools.join("tool-config.json");
        let write_config = |python: &Path| {
            std::fs::write(&config, serde_json::json!({ "python": python }).to_string()).unwrap();
        };
        let ready_for = |python: &Path| {
            serde_json::json!({
                "event": "ready",
                "config_path": config,
                "python": python,
            })
        };

        // Ready and config agree on the exact venv interpreter:
        // accepted, and returned as the venv path itself so the
        // venv's packages stay visible.
        write_config(&venv_python);
        let (_, python) = validate_bootstrap_ready(
            &ready_for(&venv_python),
            &home,
            &base.join("checkout"),
            "python3",
        )
        .unwrap();
        assert_eq!(Path::new(&python), venv_python);

        // The same outside interpreter named directly is foreign.
        write_config(&outside);
        assert!(
            validate_bootstrap_ready(
                &ready_for(&outside),
                &home,
                &base.join("checkout"),
                "python3"
            )
            .is_err()
        );

        // A symlink elsewhere under tools gets no exception.
        let stray = tools.join("python");
        std::os::unix::fs::symlink(&outside, &stray).unwrap();
        write_config(&stray);
        assert!(
            validate_bootstrap_ready(&ready_for(&stray), &home, &base.join("checkout"), "python3")
                .is_err()
        );

        // Ready/config disagreement cannot borrow the exception.
        write_config(&outside);
        assert!(
            validate_bootstrap_ready(
                &ready_for(&venv_python),
                &home,
                &base.join("checkout"),
                "python3"
            )
            .is_err()
        );
        // Nor can a ready-only venv path with no config entry.
        std::fs::write(&config, "{}").unwrap();
        assert!(
            validate_bootstrap_ready(
                &ready_for(&venv_python),
                &home,
                &base.join("checkout"),
                "python3"
            )
            .is_err()
        );

        // A venv link to a non-executable regular file is missing.
        let plain = base.join("plain-file");
        std::fs::write(&plain, "not executable").unwrap();
        std::fs::remove_file(&venv_python).unwrap();
        std::os::unix::fs::symlink(&plain, &venv_python).unwrap();
        write_config(&venv_python);
        assert!(
            validate_bootstrap_ready(
                &ready_for(&venv_python),
                &home,
                &base.join("checkout"),
                "python3"
            )
            .is_err()
        );
        std::fs::remove_dir_all(base).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn bootstrap_ready_accepts_mac_source_layout_and_requires_tool_agreement() {
        use std::os::unix::fs::PermissionsExt;
        let base =
            std::env::temp_dir().join(format!("atlas-bootstrap-mac-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("atlas-data");
        let tools = home.join("tools");
        let root = base.join("atlas");
        let assetstudio =
            tools.join("assetstudio-0.19.0/AssetStudioModCLI_net8_portable/AssetStudioModCLI.dll");
        let terrain_probe = tools.join("terrain-probe/TerrainProbe.dll");
        let schema_probe = root.join("importer/SchemaProbe/published/SchemaProbe.dll");
        let rasterizers = root.join("bin");
        let dotnet = base.join("system/dotnet/dotnet");
        for file in [&assetstudio, &terrain_probe, &schema_probe, &dotnet] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "tool").unwrap();
        }
        std::fs::set_permissions(&dotnet, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(&rasterizers).unwrap();
        let values = serde_json::json!({
            "terrain_probe": terrain_probe,
            "assetstudio": assetstudio,
            "dotnet": dotnet,
            "python": "python3",
            "rasterizers": rasterizers,
            "schema_probe": schema_probe,
            "platform": "osx-arm64",
        });
        let config = tools.join("tool-config.json");
        std::fs::write(&config, values.to_string()).unwrap();
        let mut ready = values.clone();
        ready["event"] = "ready".into();
        ready["config_path"] = serde_json::json!(config);
        assert!(validate_bootstrap_ready(&ready, &home, &root, "python3").is_ok());

        // The ready event cannot name different tools from the
        // config handed to the importer.
        let other_dotnet = base.join("system/other-dotnet");
        std::fs::write(&other_dotnet, "tool").unwrap();
        std::fs::set_permissions(&other_dotnet, std::fs::Permissions::from_mode(0o755)).unwrap();
        ready["dotnet"] = serde_json::json!(other_dotnet);
        assert!(validate_bootstrap_ready(&ready, &home, &root, "python3").is_err());
        std::fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn separate_application_directory_never_uses_original_atlas_name() {
        assert!(
            app_dir().to_string_lossy().ends_with("Atlas")
                || std::env::var_os("ATLAS_DISTRIBUTION_HOME").is_some()
        );
    }
}

pub fn local_python() -> String {
    python_default(&resources())
}

/// Friendly label for an extraction script in the step list.
fn step_label(name: &str) -> String {
    let label = match name {
        "mesh-depth" => "Mesh Depth",
        "finalise" => "Finalising and publishing data",
        "extract_world.py" => "World objects",
        "extract_cave_batches.py" => "Caves",
        "prepare_overlay_sites.py" | "extract_overlay_sites.py" => "Overlay sites",
        "prepare_ion_cubes.py" | "augment_ion_cubes.py" => "Ion cubes",
        "prepare_placeholder_census.py" | "augment_placeholder_objects.py" => "Nested objects",
        "augment_object_catalog.py" | "build_catalog.py" => "Object catalogue",
        "prepare_object_capabilities.py" | "extract_object_capabilities.py" => {
            "Object capabilities"
        }
        "extract_tech_info.py" => "Tech information",
        "build_entity_identifiers.py" => "Entity identifiers",
        "extract_full_terrain.py" => "Full-Resolution Terrain",
        "build_small_caves.py" => "Small Caves",
        "extract_world_features.py" => "World features",
        "extract_startmask.py" => "Lifepod area",
        "extract_aurora_shape.py" | "extract_aurora_hazards.py" => "Aurora",
        "extract_routes_placement.py" => "Routes and placement",
        "extract_planning.py" => "Tools rules",
        "extract_commands.py" => "Console commands",
        "extract_fragment_models.py" => "Fragment models",
        "extract_base_planner.py" => "Base Planning catalogue",
        "extract_aurora_models.py" => "Aurora models",
        "extract_structure_models.py" => "Structure models",
        "extract_terrain_colours.py" => "Terrain colours",
        "extract_encyclopedia.py" => "Encyclopedia entries",
        "extract_recipes.py" => "Crafting recipes",
        "extract_crafting_icons.py" => "Crafting icons",
        "extract_events.py" => "Events and radio entries",
        "extract_event_audio.py" => "Event and radio audio",
        "extract_encyclopedia_prefabs.py" => "Encyclopedia statistics",
        "extract_encyclopedia_details.py" => "Encyclopedia details",
        "extract_field_guide.py" => "Field guide",
        other => return other.trim_end_matches(".py").replace('_', " "),
    };
    label.to_owned()
}

/// Conservative planning baselines for optional import families (not measured sizes).
#[cfg(test)]
mod progress_tests {
    use super::*;

    #[test]
    fn import_view_groups_steps_and_log_fills_panel() {
        let mut setup = Setup::first_import(None);
        setup.running = true;
        setup.progress = f32::NAN;
        setup.scripts = Some(serde_json::json!({
            "script_progress": 0.42,
            "remaining_seconds": 300,
            "steps": [
                {"name": "extract_world.py", "state": "done", "fraction": 1.0},
                {"name": "extract_encyclopedia.py", "state": "active", "fraction": 0.5},
                {"name": "extract_recipes.py", "state": "active", "fraction": 0.25},
                {"name": "extract_events.py", "state": "pending", "fraction": 0.0}
            ]
        }));
        for i in 0..80 {
            setup.logs.push_back(format!("log line {i}"));
        }
        let ctx = egui::Context::default();
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1100., 900.),
                    )),
                    ..Default::default()
                },
                |ctx| setup.ui(ctx),
            ));
        }
        let output = output.unwrap();
        let texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => {
                    Some((text.galley.text().to_owned(), text.pos, text.galley.size()))
                }
                _ => None,
            })
            .collect();
        let find = |name: &str| {
            texts
                .iter()
                .find(|(text, _, _)| text == name)
                .unwrap_or_else(|| panic!("missing {name}: {texts:?}"))
        };
        // Hierarchy: overall, then active steps, then current operation, then log.
        let overall = find("Overall Import").1;
        let encyclopedia = find("Encyclopedia entries").1;
        let recipes = find("Crafting recipes").1;
        let operation = find("Current operation").1;
        let log = find("Import Log").1;
        assert!(overall.y < encyclopedia.y && encyclopedia.y < recipes.y);
        assert!(recipes.y < operation.y && operation.y < log.y);
        assert!(texts.iter().any(|(t, _, _)| t.contains("1 step complete")));
        assert!(texts.iter().any(|(t, _, _)| t.starts_with("Next:")));
        // Spinner text starts after the reserved spinner square, no overlap.
        let preparing = find("Preparing local data. First import can take several minutes.");
        assert!(preparing.1.x >= 30., "spinner text at {}", preparing.1.x);
        // Log occupies the lower majority of the panel, newest line visible.
        assert!(log.y < 450., "log header at {}", log.y);
        let newest = texts
            .iter()
            .rev()
            .find(|(t, _, _)| t == "log line 79")
            .unwrap();
        assert!(newest.1.y > 700., "newest log line at {}", newest.1.y);
    }

    #[test]
    fn preparing_bars_do_not_overlap_at_narrow_width() {
        // Photo regression: the animated overall bar painted its spinner
        // over "Preparing…" and the current-operation percentage sat on
        // the bar. Status text now lives outside the bars.
        let mut setup = Setup::first_import(None);
        setup.running = true;
        setup.progress = f32::NAN;
        setup.scripts = None;
        setup
            .logs
            .push_back("Checking local extraction tools".into());
        let ctx = egui::Context::default();
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420., 700.),
                    )),
                    ..Default::default()
                },
                |ctx| setup.ui(ctx),
            ));
        }
        let output = output.unwrap();
        let texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                )),
                _ => None,
            })
            .collect();
        for name in [
            "Overall Import",
            "Preparing…",
            "Current operation",
            "Working…",
        ] {
            assert!(
                texts.iter().any(|(text, _)| text == name),
                "missing {name}: {texts:?}"
            );
        }
        // No two text rects overlap, and none leaves the panel.
        for (i, (name, rect)) in texts.iter().enumerate() {
            assert!(
                rect.right() <= 421.,
                "{name} extends to {} rect {rect:?} all {texts:?}",
                rect.right()
            );
            for (other, other_rect) in &texts[i + 1..] {
                let overlap = rect.intersect(*other_rect);
                assert!(
                    overlap.width() <= 1. || overlap.height() <= 1.,
                    "{name} {rect:?} overlaps {other} {other_rect:?}"
                );
            }
        }
        // Preparing/Working sit right of their bars, not on them: their
        // left edge is past the panel midpoint at this width.
        for name in ["Preparing…", "Working…"] {
            let rect = texts.iter().find(|(text, _)| text == name).unwrap().1;
            assert!(rect.left() > 210., "{name} at {}", rect.left());
        }
    }

    #[test]
    fn forwarded_script_log_updates_overall_bar_without_visible_json() {
        let mut setup = Setup::first_import(None);
        setup.push(r#"{"event":"script-progress","script_index":2,"script_total":3,"script_progress":0.38}"#.into());
        assert!(setup.logs.is_empty());
        assert_eq!(setup.scripts.as_ref().unwrap()["script_total"], 3);
    }

    #[test]
    fn elapsed_prefix_format() {
        assert_eq!(
            crate::format::elapsed_clock(std::time::Duration::from_secs(204)),
            "[00:03:24]"
        );
        assert_eq!(
            crate::format::elapsed_clock(std::time::Duration::from_secs(3725)),
            "[01:02:05]"
        );
    }

    #[test]
    #[cfg(unix)]
    fn log_lines_carry_elapsed_prefix_and_final_summary_survives_drain() {
        let (tx, rx) = mpsc::sync_channel(256);
        let mut command = crate::process::command("python3");
        // Summary lines print immediately before exit: the post-exit drain
        // must forward them as log lines, not swallow them.
        command.args([
            "-c",
            r#"import json
print(json.dumps({"event":"progress","message":"Starting Map stage","progress":None}))
print(json.dumps({"event":"timing","message":"=== Import timing summary ==="}))
print(json.dumps({"event":"timing","message":"Total importer time: 12m 34s"}))
"#,
        ]);
        run_command(
            &mut command,
            &tx,
            &Arc::new(AtomicBool::new(false)),
            std::time::Instant::now(),
            &mut runner::LogFile::disabled(),
        )
        .unwrap();
        let logs: Vec<_> = rx
            .try_iter()
            .filter_map(|m| match m {
                Message::Log(line) => Some(line),
                _ => None,
            })
            .collect();
        assert!(
            logs.iter()
                .any(|line| line.starts_with("[00:00:") && line.contains("Starting Map stage")),
            "{logs:?}"
        );
        assert!(
            logs.iter()
                .any(|line| line.contains("=== Import timing summary ===")),
            "{logs:?}"
        );
        assert!(
            logs.iter()
                .any(|line| line.contains("Total importer time: 12m 34s")),
            "{logs:?}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn log_file_holds_every_line_including_timing_summary() {
        let path =
            std::env::temp_dir().join(format!("atlas-import-log-test-{}.log", std::process::id()));
        let (mut log, warning) = runner::LogFile::open(&path);
        assert!(warning.is_none());
        let (tx, _rx) = mpsc::sync_channel(256);
        let mut command = crate::process::command("python3");
        // More lines than the 1000-line in-memory cap, summary last:
        // the file must keep the first line and the summary alike.
        command.args([
            "-c",
            "for i in range(1500): print(f'line {i}')\nprint('=== Import timing summary ===')\nprint('Total importer time: 12m 34s')",
        ]);
        run_command(
            &mut command,
            &tx,
            &Arc::new(AtomicBool::new(false)),
            std::time::Instant::now(),
            &mut log,
        )
        .unwrap();
        drop(log);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 1502);
        assert!(lines[0].contains("line 0"), "{}", lines[0]);
        assert!(lines[1499].contains("line 1499"), "{}", lines[1499]);
        assert!(lines[1500].contains("=== Import timing summary ==="));
        assert!(lines[1501].contains("Total importer time: 12m 34s"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn copy_uses_uncapped_log_file_and_path_is_shown() {
        let path =
            std::env::temp_dir().join(format!("atlas-import-copy-test-{}.log", std::process::id()));
        let full: Vec<_> = (0..1500).map(|i| format!("[00:00:01] line {i}")).collect();
        std::fs::write(&path, full.join("\n")).unwrap();
        let mut setup = Setup::first_import(None);
        setup.log_file = path.clone();
        for line in &full {
            setup.push(line.clone());
        }
        // View capped, copy not.
        assert_eq!(setup.logs.len(), 1000);
        assert_eq!(setup.log_lines_total, 1500);
        let copied = setup.full_log_text();
        assert_eq!(copied.lines().count(), 1500);
        assert!(copied.starts_with("[00:00:01] line 0"));
        assert!(copied.ends_with("[00:00:01] line 1499"));
        // Path and truncation note are visible in the import view.
        setup.running = true;
        let ctx = egui::Context::default();
        let mut output = None;
        for _ in 0..2 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1100., 900.),
                    )),
                    ..Default::default()
                },
                |ctx| setup.ui(ctx),
            ));
        }
        let texts: Vec<_> = output
            .unwrap()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(
            texts
                .iter()
                .any(|t| t.contains(&path.display().to_string())),
            "{texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| t.contains("latest 1000 of 1500 lines")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|t| t == "Open Log Folder"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn failed_import_marks_remaining_steps_as_not_run() {
        let mut setup = Setup::first_import(None);
        setup.running = false;
        setup.error = Some("same file".into());
        setup.scripts = Some(serde_json::json!({
            "script_progress": 0.4,
            "steps": [
                {"name": "extract_world.py", "state": "done", "fraction": 1.0},
                {"name": "extract_encyclopedia.py", "state": "pending", "fraction": 0.0},
                {"name": "extract_recipes.py", "state": "pending", "fraction": 0.0}
            ]
        }));
        let ctx = egui::Context::default();
        let mut output = None;
        for _ in 0..2 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1100., 900.),
                    )),
                    ..Default::default()
                },
                |ctx| setup.ui(ctx),
            ));
        }
        let texts: Vec<_> = output
            .unwrap()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Import stopped") && t.contains("2 steps did not run")),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|t| t.starts_with("Next:")), "{texts:?}");
    }

    #[test]
    #[cfg(unix)]
    fn importer_script_event_updates_overall_bar_without_logging_json() {
        let (tx, rx) = mpsc::sync_channel(256);
        let mut command = crate::process::command("python3");
        command.args(["-c", r#"import json
print(json.dumps({"event":"script-progress","script_index":2,"script_completed":1,"script_total":3,"script_progress":0.38446601941747577,"script_name":"extract_encyclopedia_prefabs.py","remaining_seconds":38.745381635664884}))
print(json.dumps({"event":"progress","message":"Reading entries","progress":0.15}))
"#]);
        run_command(
            &mut command,
            &tx,
            &Arc::new(AtomicBool::new(false)),
            std::time::Instant::now(),
            &mut runner::LogFile::disabled(),
        )
        .unwrap();
        let messages: Vec<_> = rx.try_iter().collect();
        assert!(messages.iter().any(
            |m| matches!(m, Message::Scripts(v) if v["script_index"] == 2 && v["script_total"] == 3)
        ));
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::Progress(v) if (*v-0.15).abs()<0.001))
        );
        assert!(
            !messages
                .iter()
                .any(|m| matches!(m, Message::Log(line) if line.contains("script-progress")))
        );
    }
}

#[cfg(test)]
mod home_migration_tests {
    use super::*;
    #[test]
    fn legacy_home_moves_without_merging_existing_data() {
        let base =
            std::env::temp_dir().join(format!("atlas-home-migration-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let legacy = base.join("Subnautica Atlas Distribution");
        std::fs::create_dir_all(legacy.join("data")).unwrap();
        std::fs::write(legacy.join("data/retained"), b"original").unwrap();
        let home = migrate_home(&base);
        assert_eq!(home, base.join("Atlas"));
        assert_eq!(
            std::fs::read(home.join("data/retained")).unwrap(),
            b"original"
        );
        std::fs::create_dir(&legacy).unwrap();
        std::fs::write(legacy.join("untouched"), b"legacy").unwrap();
        assert_eq!(migrate_home(&base), home);
        assert!(legacy.join("untouched").exists());
        std::fs::remove_dir_all(base).unwrap();
    }
}
