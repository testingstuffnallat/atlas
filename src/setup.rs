//! Locate private resources and coordinate cancellable extraction worker processes.
#[path = "setup_runner.rs"]
mod runner;
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui;
/// Pin a child process's home/config/temp/cache locations inside
/// the Atlas root (see runner::root_env). Save reading and data
/// deletion use the same environment as imports.
pub(crate) use runner::dataset_lock;
pub(crate) use runner::root_env as pin_root_env;
#[cfg(all(test, unix))]
use runner::run_command;
use runner::{
    ImportFailureSummary, ImportMode, ImportOptions, Message, QueuedImport, import_log_history_dir,
    import_queue,
};
#[cfg(test)]
use runner::{read_lines_lossy, validate_bootstrap_ready};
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
        .map(|path| crate::common::normalize_windows_path(&path))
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

/// Canonical form of a folder path for comparison: resolves
/// symlinks, trailing slashes and `.`/`..` when the folder
/// exists; otherwise normalises lexically against the working
/// directory. Two spellings of one folder compare equal.
fn canonical_folder(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalised = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalised.pop();
            }
            other => normalised.push(other.as_os_str()),
        }
    }
    normalised
}

fn same_folder(left: &Path, right: &Path) -> bool {
    canonical_folder(left) == canonical_folder(right)
}

/// Rename only an unambiguous previous home. Never merge or overwrite an Atlas
/// folder; if migration fails, retain access to the old data instead of losing it.
fn migrate_home(base: &Path) -> PathBuf {
    let current = base.join("Atlas");
    let legacy = base.join("Subnautica Atlas Distribution");
    // symlink_metadata, not exists(): a broken symlink at either
    // name is present, not missing, and must never be renamed over
    // or treated as an empty slot.
    if let Ok(metadata) = std::fs::symlink_metadata(&current) {
        if metadata.file_type().is_symlink() && !current.exists() {
            crate::persistence::notice(format!(
                "The Atlas folder {} is a broken symbolic link, so the previous Atlas folder was not moved over it. Fix or remove the link to use that location.",
                current.display()
            ));
        }
        return current;
    }
    match std::fs::symlink_metadata(&legacy) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            crate::persistence::notice(format!(
                "The previous Atlas folder {} is a symbolic link, so it was not moved automatically. Its target was left untouched.",
                legacy.display()
            ));
            return current;
        }
        Ok(metadata) if metadata.is_dir() => {}
        _ => return current,
    }
    // Recheck immediately before the rename, and again after a
    // failure: another Atlas process may have created (or migrated
    // to) Atlas in between, in which case that folder is the home,
    // not the legacy one.
    if std::fs::symlink_metadata(&current).is_ok() {
        return current;
    }
    if std::fs::rename(&legacy, &current).is_err() {
        if std::fs::symlink_metadata(&current).is_ok() {
            return current;
        }
        return legacy;
    }
    current
}

/// Stored paths may still name the old home after the atomic directory rename.
/// Custom external data folders and existing paths are left untouched.
pub fn relocated_path(path: PathBuf) -> PathBuf {
    let path = crate::common::normalize_windows_path(&path);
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
    "importer/registry.json",
    "importer/orchestrator.py",
    "importer/import_game.py",
    "importer/fs_ops.py",
    "importer/map_artifacts.py",
    "importer/lib/planning_context.py",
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
    Some(crate::common::normalize_windows_path(&root))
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
    crate::common::normalize_windows_path(&explicit.unwrap_or(manifest_dir))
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
        .ok_or_else(|| "Select your Subnautica or Below Zero game installation.".to_owned())?;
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
            "Select your {} game installation, or switch games with the switcher at the bottom-right of Atlas.",
            expected.label()
        ));
    }
    Ok(root)
}
/// Basic Setup map resolution preset. Exact artifact sets are
/// applied by `Setup::apply_basic_selection`; Unfinished data
/// (including Precursor Arch Links and Brine Pools) is never part of
/// a preset.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BasicPreset {
    Low,
    Standard,
    // Shown as High; the saved/registry ID stays "ultra" so
    // existing selections keep working.
    High,
}

/// Exact Basic Setup card descriptions. Low differs by game because
/// Below Zero has no Scanner Terrain and its Low preset includes terrain
/// textures; the other descriptions are shared.
fn basic_map_description(preset: BasicPreset, below_zero: bool) -> &'static str {
    match preset {
        BasicPreset::Low if below_zero => {
            "Fastest import and smallest storage size. Uses the full world terrain at 1024×1024 resolution with terrain textures."
        }
        BasicPreset::Low => {
            "Fastest import and smallest storage size. Uses the scanner mesh at 1024×1024 resolution, without terrain textures."
        }
        BasicPreset::Standard => {
            "Recommended balance of detail, import time and storage. Uses the full world terrain at 4096×4096 resolution with terrain textures."
        }
        BasicPreset::High => {
            "Sharpest terrain mesh for extra details. Full terrain with 0.25 m per pixel and terrain textures, but the largest and slowest import."
        }
    }
}

const BASIC_DATA_CARDS: [(&str, &str); 5] = [
    (
        "Crafting",
        "Recipes, ingredients, crafting trees, and material totals for planning what resources to gather and which items to craft.",
    ),
    (
        "Base Planning",
        "Complete base planning with game-accurate models and placement, providing resource cost, energy usage, and structural integrity data.",
    ),
    (
        "Tools",
        "Tools for tracking blueprints, energy and fuel rules, commands, food, gardening, and resource renewal, as well as detailed base location comparisons.",
    ),
    (
        "Encyclopedia",
        "Complete database of PDA entries, images, creature, and item statistics, as well as acquisition details and game reference data.",
    ),
    (
        "Events",
        "Full list of story triggers, radio messages, goals, and progression events, including their requirements.",
    ),
];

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
    /// Settings → Unfinished → Mesh Depth, synced by the app.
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
    error: Option<ImportFailureSummary>,
    receiver: mpsc::Receiver<Message>,
    sender: mpsc::SyncSender<Message>,
    pub ready: bool,
    /// A job finished, successfully or not. Consumed by the app to
    /// invalidate data even after partial publication/failure.
    pub finished: bool,
    pub back_requested: bool,
    started: Option<std::time::Instant>,
    progress: f32,
    scripts: Option<serde_json::Value>,
    show_options: bool,
    /// Import Data imports start immediately on entry, with no
    /// confirmation or plan list; a validation failure clears
    /// this and opens the options form instead.
    auto_start: bool,
    /// Advanced Setup group open state, seeded from the shared
    /// defaults on every Setup construction.
    open_groups: std::collections::BTreeMap<String, bool>,
    /// Basic Setup is the default first-setup screen; Advanced
    /// Setup is the detailed dashboard behind its top-right
    /// button, and Back there returns here. Import Data section
    /// imports never use Basic.
    basic_available: bool,
    basic_view: bool,
    /// Advanced edits made after leaving Basic: Back keeps them
    /// and Start imports them instead of reapplying the preset.
    advanced_edited: bool,
    basic_snapshot: Option<(
        std::collections::BTreeSet<String>,
        atlas_core::map_artifacts::Selection,
    )>,
    legacy_reimport: bool,
    basic_preset: BasicPreset,
    /// Preset actually attempted in this Setup, so a failure badge
    /// belongs to that preset only, not every preset sharing the
    /// same Map Objects and Map Overlays sections.
    basic_attempted_preset: Option<BasicPreset>,
    /// Crafting, Base Planning, Tools, Encyclopedia, Events.
    basic_cards: [bool; 5],
    basic_show_log: bool,
    /// Imported-data (Atlas root) folder field in Basic Setup.
    data_folder: String,
    picking_data_folder: bool,
    /// Set when Basic Setup saved a new Atlas root; the app
    /// restarts so every cache resolves under the new root.
    pub restart_requested: bool,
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
                // Scanner Terrain mapping is disabled entirely; saved
                // Scanner Terrain mappings drop instead of reappearing.
                mappings: pick("mappings")
                    .into_iter()
                    .filter(|id| {
                        valid_mesh(id)
                            && crate::map_imports::options_for(profile)
                                .iter()
                                .any(|option| &option.id == id && option.source != "mini2")
                    })
                    .collect(),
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
    }
    (
        atlas_core::map_artifacts::Selection::fresh(profile),
        crate::mesh_depth::DEFAULT_RESOLUTION,
        crate::mesh_depth::DEFAULT_MEMORY_MB,
        crate::data_manager::default_setup_sections(profile),
    )
}
/// Whether a dataset can open normally, needs first import or
/// reimport, or must fail closed. The v2 gate decides: Legacy
/// opens Basic Setup for reimport with the old data untouched
/// until the v2 import succeeds; Repair and Future never open
/// as a half-usable dataset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DatasetReadiness {
    Missing,
    Legacy,
    Ready,
    Repair(String),
    Future(String),
}

pub fn dataset_readiness(data: &Path, game: crate::game_profile::Game) -> DatasetReadiness {
    use crate::import_registry::DatasetGate;
    match crate::import_registry::dataset_gate(data, game) {
        DatasetGate::Missing => DatasetReadiness::Missing,
        DatasetGate::Legacy => DatasetReadiness::Legacy,
        DatasetGate::Future => DatasetReadiness::Future(
            "This imported data uses a newer format. Update Atlas to use it.".into(),
        ),
        DatasetGate::Repair => DatasetReadiness::Repair(
            "This imported data is incomplete or belongs to another game. Choose the matching game, or reimport into an empty folder.".into(),
        ),
        // A v2 dataset is usable once the world metadata the map
        // opens with is present; a sections-only dataset still
        // opens Basic Setup rather than a broken map.
        DatasetGate::Ready if data.join("metadata.json").is_file() => DatasetReadiness::Ready,
        DatasetGate::Ready => DatasetReadiness::Missing,
    }
}

/// Existing game folder for Setup prefill. Saved and recorded paths
/// win; otherwise only a validated installation in a launcher's
/// default location is offered, never a guessed empty or
/// wrong-game path.
///
/// Auto-discovery order is Steam, then Epic, then Discord. Only
/// each launcher's default install directories (and their per-OS
/// variants) are checked, plus Steam libraries registered in
/// `libraryfolders.vdf`. Desktop, home and other user folders are
/// never scanned. Every candidate is validated by
/// `normalize_game_for`, so a wrong folder-name guess is harmless.
/// Pure so every platform's paths can be simulated in tests.
// Variants are constructed per target OS and in tests for all three.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiscoveryPlatform {
    MacOs,
    Windows,
    Linux,
}

impl DiscoveryPlatform {
    fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Linux
        }
    }
}

/// Environment roots auto-discovery may build default paths from.
#[derive(Clone, Copy, Default)]
struct DiscoveryEnv<'a> {
    home: Option<&'a Path>,
    user_profile: Option<&'a Path>,
    local_app_data: Option<&'a Path>,
    program_files: Option<&'a Path>,
    program_files_x86: Option<&'a Path>,
    xdg_data_home: Option<&'a Path>,
}

/// Install folder names each launcher uses for a game, most
/// specific first. Steam's Below Zero folder was historically
/// "Subnautica Expansion"; Epic and Discord use the spaced or
/// concatenated title. Validation rejects any wrong guess.
fn install_folder_names(
    profile: crate::game_profile::Game,
    launcher: &str,
) -> &'static [&'static str] {
    use crate::game_profile::Game;
    match (profile, launcher) {
        (Game::Subnautica, _) => &["Subnautica"],
        (Game::BelowZero, "steam") => &["SubnauticaZero", "Subnautica Expansion"],
        (Game::BelowZero, "epic") => &[
            "SubnauticaBelowZero",
            "Subnautica Below Zero",
            "SubnauticaZero",
        ],
        (Game::BelowZero, _) => &[
            "Subnautica Below Zero",
            "SubnauticaBelowZero",
            "SubnauticaZero",
        ],
    }
}

/// Default Steam roots for a platform. Registered libraries from
/// `libraryfolders.vdf` are added by the caller, after these.
fn steam_roots(platform: DiscoveryPlatform, env: DiscoveryEnv) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    match platform {
        DiscoveryPlatform::MacOs => {
            if let Some(home) = env.home {
                roots.push(home.join("Library/Application Support/Steam"));
            }
        }
        DiscoveryPlatform::Windows => {
            for root in [env.program_files_x86, env.program_files]
                .into_iter()
                .flatten()
            {
                roots.push(root.join("Steam"));
            }
        }
        DiscoveryPlatform::Linux => {
            if let Some(data) = env.xdg_data_home {
                roots.push(data.join("Steam"));
            }
            if let Some(home) = env.home {
                for relative in [
                    ".local/share/Steam",
                    ".steam/steam",
                    ".steam/root",
                    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
                    "snap/steam/common/.local/share/Steam",
                ] {
                    roots.push(home.join(relative));
                }
            }
        }
    }
    roots
}

/// Default Epic roots: folders directly containing game folders.
/// Linux has no official Epic launcher, so the Heroic client's
/// default (`~/Games/Heroic`, and its Flatpak variant) stands in;
/// Heroic's macOS default is the same folder.
fn epic_roots(platform: DiscoveryPlatform, env: DiscoveryEnv) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    match platform {
        DiscoveryPlatform::MacOs => {
            roots.push(PathBuf::from("/Users/Shared/Epic Games"));
            if let Some(home) = env.home {
                roots.push(home.join("Library/Application Support/Epic Games"));
                roots.push(home.join("Games/Heroic"));
            }
        }
        DiscoveryPlatform::Windows => {
            for root in [env.program_files, env.program_files_x86]
                .into_iter()
                .flatten()
            {
                roots.push(root.join("Epic Games"));
            }
        }
        DiscoveryPlatform::Linux => {
            if let Some(home) = env.home {
                roots.push(home.join("Games/Heroic"));
                roots.push(home.join(".var/app/com.heroicgameslauncher.hgl/Games/Heroic"));
            }
        }
    }
    roots
}

/// Default Discord store roots. The Discord store shipped on
/// Windows (`%LOCALAPPDATA%\DiscordGames`) and macOS
/// (`/Applications/DiscordGames`); it had no Linux default.
fn discord_roots(platform: DiscoveryPlatform, env: DiscoveryEnv) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    match platform {
        DiscoveryPlatform::MacOs => roots.push(PathBuf::from("/Applications/DiscordGames")),
        DiscoveryPlatform::Windows => {
            if let Some(local) = env.local_app_data {
                roots.push(local.join("DiscordGames"));
            }
            if let Some(profile) = env.user_profile {
                roots.push(profile.join("AppData/Local/DiscordGames"));
            }
        }
        DiscoveryPlatform::Linux => {}
    }
    roots
}

fn standard_install_candidates(
    profile: crate::game_profile::Game,
    platform: DiscoveryPlatform,
    env: DiscoveryEnv,
    steam_libraries: &[PathBuf],
) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push = |candidate: PathBuf| {
        // Dedupe on the separator-normalised form: the same Windows
        // folder built from LOCALAPPDATA and from USERPROFILE must
        // appear once, on any host running these tests.
        let key = candidate.display().to_string().replace('\\', "/");
        if !candidates
            .iter()
            .any(|existing| existing.display().to_string().replace('\\', "/") == key)
        {
            candidates.push(candidate);
        }
    };
    // Steam first: default roots, then registered libraries.
    for root in steam_roots(platform, env) {
        for name in install_folder_names(profile, "steam") {
            push(root.join("steamapps/common").join(name));
        }
    }
    for library in steam_libraries {
        for name in install_folder_names(profile, "steam") {
            push(library.join("steamapps/common").join(name));
        }
    }
    // Then Epic, then Discord. On macOS the game folder contains
    // the `.app` bundle, which `normalize_game_for` resolves.
    for root in epic_roots(platform, env) {
        for name in install_folder_names(profile, "epic") {
            push(root.join(name));
        }
    }
    for root in discord_roots(platform, env) {
        for name in install_folder_names(profile, "discord") {
            push(root.join(name));
        }
    }
    candidates
}

/// Library roots from Steam's `libraryfolders.vdf`: modern
/// `"path"` rows, plus the legacy numeric rows naming a Steam
/// library folder.
fn steam_library_paths(vdf: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in vdf.lines() {
        let mut fields = line.split('"').filter(|field| !field.trim().is_empty());
        let Some(key) = fields.next().map(str::trim) else {
            continue;
        };
        let Some(value) = fields.next() else {
            continue;
        };
        if key == "path"
            || (key.bytes().all(|byte| byte.is_ascii_digit())
                && value.to_lowercase().contains("steam"))
        {
            let path = PathBuf::from(value.replace("\\\\", "\\"));
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

pub(crate) fn existing_game_folder(profile: crate::game_profile::Game) -> String {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push_saved = |path: PathBuf| {
        if let Some(saved) = crate::persistence::load_state::<Option<String>>(&path, None)
            .filter(|saved| !saved.trim().is_empty())
        {
            candidates.push(PathBuf::from(saved));
        }
    };
    push_saved(profile.state_at(&app_dir()).join("import-path.json"));
    if let Some(parent) = crate::storage::data_dir_for(profile).parent() {
        push_saved(profile.state_at(parent).join("import-path.json"));
    }
    if let Some(source) = std::fs::read(crate::storage::data_dir_for(profile).join("manifest.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| {
            value
                .get("source_game")
                .and_then(|path| path.as_str())
                .map(PathBuf::from)
        })
    {
        candidates.push(source);
    }
    let platform = DiscoveryPlatform::current();
    let home = env_path("HOME");
    let user_profile = env_path("USERPROFILE");
    let local_app_data = env_path("LOCALAPPDATA");
    let program_files = env_path("ProgramFiles");
    let program_files_x86 = env_path("ProgramFiles(x86)");
    let xdg_data_home = env_path("XDG_DATA_HOME");
    let env = DiscoveryEnv {
        home: home.as_deref(),
        user_profile: user_profile.as_deref(),
        local_app_data: local_app_data.as_deref(),
        program_files: program_files.as_deref(),
        program_files_x86: program_files_x86.as_deref(),
        xdg_data_home: xdg_data_home.as_deref(),
    };
    // Steam libraries registered in libraryfolders.vdf, read from
    // each default Steam root that has one.
    let mut steam_libraries: Vec<PathBuf> = Vec::new();
    for root in steam_roots(platform, env) {
        for vdf in [
            root.join("steamapps/libraryfolders.vdf"),
            root.join("config/libraryfolders.vdf"),
        ] {
            if let Ok(text) = std::fs::read_to_string(&vdf) {
                for library in steam_library_paths(&text) {
                    if !steam_libraries.contains(&library) {
                        steam_libraries.push(library);
                    }
                }
            }
        }
    }
    candidates.extend(standard_install_candidates(
        profile,
        platform,
        env,
        &steam_libraries,
    ));
    candidates
        .into_iter()
        .find(|candidate| normalize_game_for(profile, candidate).is_ok())
        .map(|candidate| candidate.display().to_string())
        .unwrap_or_default()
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
        let mut setup = Self {
            profile,
            game: existing_game_folder(profile),
            mode: ImportMode::Full,
            python: String::new(),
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
            error: error.map(ImportFailureSummary::from),
            receiver,
            sender,
            ready: false,
            finished: false,
            back_requested: false,
            started: None,
            progress: 0.,
            scripts: None,
            show_options: false,
            auto_start: false,
            open_groups: std::collections::BTreeMap::new(),
            basic_available: true,
            basic_view: true,
            advanced_edited: false,
            basic_snapshot: None,
            legacy_reimport: false,
            basic_preset: BasicPreset::Standard,
            basic_attempted_preset: None,
            basic_cards: [true; 5],
            basic_show_log: false,
            data_folder: app_dir().display().to_string(),
            picking_data_folder: false,
            restart_requested: false,
        };
        // Restore the last Basic choices (Standard, all cards on
        // for a fresh install), so a storage-folder restart
        // returns to the same Basic Setup.
        if let Some(saved) = crate::persistence::load_state::<Option<serde_json::Value>>(
            &profile.state_at(&app_dir()).join("setup-selection.json"),
            None,
        ) {
            setup.basic_preset = match saved["basic_preset"].as_str() {
                Some("low") => BasicPreset::Low,
                Some("ultra") => BasicPreset::High,
                _ => BasicPreset::Standard,
            };
            if let Some(cards) = saved["basic_cards"].as_array() {
                for (slot, value) in setup.basic_cards.iter_mut().zip(cards) {
                    *slot = value.as_bool().unwrap_or(true);
                }
            }
        }
        setup.legacy_reimport = matches!(
            dataset_readiness(&crate::storage::data_dir_for(profile), profile),
            DatasetReadiness::Legacy
        );
        setup.apply_basic_selection();
        setup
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
        setup.basic_available = false;
        setup.basic_view = false;
        setup.mode = ImportMode::Encyclopedia;
        setup.auto_start = true;
        setup
    }
    pub fn crafting_import() -> Self {
        Self::crafting_import_for(crate::game_profile::active())
    }
    pub fn crafting_import_for(profile: crate::game_profile::Game) -> Self {
        let mut setup = Self::first_import_for(profile, None);
        setup.basic_available = false;
        setup.basic_view = false;
        setup.mode = ImportMode::Crafting;
        setup.auto_start = true;
        setup
    }
    pub fn events_import() -> Self {
        Self::events_import_for(crate::game_profile::active())
    }
    pub fn events_import_for(profile: crate::game_profile::Game) -> Self {
        let mut setup = Self::first_import_for(profile, None);
        setup.basic_available = false;
        setup.basic_view = false;
        setup.mode = ImportMode::Events;
        setup.auto_start = true;
        setup
    }
    pub fn section_import(key: String) -> Self {
        Self::section_import_for(crate::game_profile::active(), key)
    }
    /// Section import for one named game, independent of the active
    /// game: background/Data Manager jobs carry their own game.
    pub fn section_import_for(profile: crate::game_profile::Game, key: String) -> Self {
        let mut setup = Self::first_import_for(profile, None);
        setup.basic_available = false;
        setup.basic_view = false;
        // Composite Map rows import their exact sections plus
        // transitive prerequisites, through the setup-sections
        // path. Every other key keeps its section routing,
        // including All and Map. Imports start immediately.
        let composite: Option<&[&str]> = match key.as_str() {
            "map-objects" => Some(&crate::data_manager::MAP_OBJECTS_KEYS),
            "map-overlays" => Some(&crate::data_manager::MAP_OVERLAYS_KEYS),
            _ => None,
        };
        if let Some(keys) = composite {
            let mut sections = std::collections::BTreeSet::new();
            for key in crate::data_manager::parts_for_keys(profile, keys)
                .into_iter()
                .map(|part| part.key.clone())
            {
                crate::data_manager::toggle_setup_section(&mut sections, profile, &key, true);
            }
            setup.mode = ImportMode::Sections(sections);
            setup.auto_start = true;
        } else {
            setup.auto_start = true;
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
        setup.basic_available = false;
        setup.basic_view = false;
        setup.regenerate_dependents = true;
        // Imports and generation start immediately; deletion
        // asks once, in the confirmation dialog on entry.
        setup.auto_start = request.action != "delete";
        setup.confirm_delete = request.action == "delete";
        setup.mode = ImportMode::Profile(request);
        setup
    }
    /// Exactly one registry script, from the Debug Import Menu.
    /// Starts immediately, like Import Data section imports; a
    /// validation failure opens the options form with the error.
    pub fn debug_script_import(script_id: String) -> Self {
        Self::debug_script_import_for(crate::game_profile::active(), script_id)
    }
    pub fn debug_script_import_for(profile: crate::game_profile::Game, script_id: String) -> Self {
        let mut setup = Self::first_import_for(profile, None);
        setup.basic_available = false;
        setup.basic_view = false;
        setup.auto_start = true;
        setup.mode = ImportMode::DebugScript(script_id);
        setup
    }
    /// A map artifact delete already confirmed in the Debug
    /// Import Menu: starts immediately instead of asking again
    /// in the profile delete confirmation dialog.
    pub fn profile_delete_confirmed(request: crate::map_imports::Request) -> Self {
        let mut setup = Self::profile_import(request);
        setup.auto_start = true;
        setup.confirm_delete = false;
        setup
    }
    pub fn changed_profile(&self) -> Option<String> {
        if let ImportMode::Profile(request) = &self.mode {
            // A Mesh Depth artifact is a mesh/grid pair; its
            // primary id names only the mesh, so routing by it
            // would lose the grid and could skip recomposing
            // the selected pair. Recompose unconditionally.
            if request
                .artifacts
                .iter()
                .any(|artifact| artifact.kind == atlas_core::map_artifacts::ArtifactKind::MeshDepth)
            {
                Some("all".into())
            } else if request.artifacts.len() == 1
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
            ImportMode::DebugScript(script_id) => {
                let requested: Vec<_> = crate::debug_import_menu::default_artifact_ref(script_id)
                    .into_iter()
                    .collect();
                if requested.is_empty() {
                    None
                } else {
                    Some((
                        "reimport".into(),
                        atlas_core::map_artifacts::plan_import(
                            &requested,
                            &statuses,
                            self.regenerate_dependents,
                        ),
                    ))
                }
            }
            ImportMode::Section(key) if matches!(key.as_str(), "map" | "all") => {
                let requested = crate::map_imports::section_artifacts(
                    key,
                    self.profile,
                    &statuses,
                    self.terrain_full,
                    self.terrain_resolution,
                );
                Some((
                    "reimport".into(),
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
        serde_json::json!({"label":label,"progress":progress,"info":info,"remaining":remaining,"running":self.running,"queued":self.queued,"ready":self.ready,"cancelled":self.cancelled.load(Ordering::Acquire),"cancelling":self.cancelling,"error":self.error.as_ref().map(|error| &error.message),"log_file":self.log_file.display().to_string(),"logs":self.logs.iter().rev().take(20).collect::<Vec<_>>()})
    }
    fn save_selection(&self) {
        self.save_selection_to(&self.state_dir());
    }

    fn save_selection_to(&self, state_dir: &Path) {
        crate::persistence::save(
            &state_dir.join("setup-selection.json"),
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
                "basic_preset": match self.basic_preset {
                    BasicPreset::Low => "low",
                    BasicPreset::Standard => "standard",
                    BasicPreset::High => "ultra",
                },
                "basic_cards": self.basic_cards,
            }),
        );
    }

    fn mesh_depth_explicit(&self) -> bool {
        matches!(&self.mode, ImportMode::Profile(request)
        if request.action == "generate"
            && request.artifacts.iter().any(|artifact| {
                artifact.kind == atlas_core::map_artifacts::ArtifactKind::MeshDepth
            }))
            || matches!(&self.mode, ImportMode::DebugScript(script_id) if script_id == "build_mesh_depth")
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
                matches!(key.as_str(), "map" | "all")
            }
            ImportMode::DebugScript(script_id) => script_id == "build_mesh_depth",
            _ => false,
        }
    }
    fn mesh_depth_opted_in(&self) -> bool {
        // Explicit selection only: a mesh/grid reimport never
        // silently regenerates Mesh Depth.
        self.mesh_depth_explicit() || !self.selection.mesh_depth.is_empty()
    }
    fn mesh_depth_snapshot(&mut self) -> Option<crate::mesh_depth::GenerateOptions> {
        let statuses = if matches!(&self.mode, ImportMode::Section(key) if key == "all") {
            Some(self.statuses())
        } else {
            None
        };
        self.mesh_depth_snapshot_from(statuses.as_ref())
    }
    fn mesh_depth_snapshot_from(
        &self,
        statuses: Option<&atlas_core::map_artifacts::Statuses>,
    ) -> Option<crate::mesh_depth::GenerateOptions> {
        let debug_mesh_depth = matches!(
            &self.mode,
            ImportMode::DebugScript(script_id) if script_id == "build_mesh_depth"
        );
        if (!self.mesh_depth_feature && !debug_mesh_depth) || !self.mesh_depth_applies() {
            return None;
        }
        // All reimports a present Mesh Depth even when it was
        // generated explicitly without a saved selection. Preserve
        // that artifact's resolution instead of the Python default.
        let present_resolution = statuses.and_then(|statuses| {
            statuses
                .mesh_depth
                .iter()
                .find(|status| status.present)
                .and_then(|status| status.mesh_depth_resolution)
        });
        if !self.mesh_depth_opted_in() && present_resolution.is_none() {
            return None;
        }
        Some(
            crate::mesh_depth::GenerateOptions {
                resolution: present_resolution.unwrap_or(self.mesh_depth_resolution),
                memory_mb: self.mesh_depth_memory_mb,
            }
            .sanitized(),
        )
    }
    fn group_open(&mut self, key: &str, default_open: bool) -> bool {
        *self
            .open_groups
            .entry(key.to_owned())
            .or_insert(default_open)
    }

    /// Status, Time and Size for exact section keys, matching
    /// Import Data: actual size when present, rough estimate
    /// otherwise.
    fn keys_info(
        &self,
        keys: &[&str],
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
    ) -> crate::data_manager::RowInfo {
        let supported: Vec<String> = crate::data_manager::parts_for_keys(self.profile, keys)
            .into_iter()
            .map(|part| part.key.clone())
            .collect();
        let supported_refs: Vec<&str> = supported.iter().map(String::as_str).collect();
        let state = crate::data_manager::aggregate_state(statuses, &supported_refs);
        // Rough reimport time even when already imported.
        let estimate =
            crate::estimates::aggregate_for(self.profile, &supported, &[], &Default::default());
        crate::data_manager::RowInfo::from_state(state, estimate, false)
    }

    /// Group-header info: status covers every supported key in
    /// the group (a Failed/Stale member stays visible), but the
    /// time/size estimate covers only the currently selected
    /// keys, so the header matches what Start would import.
    fn selected_keys_info(
        &self,
        keys: &[&str],
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
    ) -> crate::data_manager::RowInfo {
        let supported: Vec<String> = crate::data_manager::parts_for_keys(self.profile, keys)
            .into_iter()
            .map(|part| part.key.clone())
            .collect();
        let supported_refs: Vec<&str> = supported.iter().map(String::as_str).collect();
        let state = crate::data_manager::aggregate_state(statuses, &supported_refs);
        let selected: Vec<String> = supported
            .iter()
            .filter(|key| self.setup_sections.contains(*key))
            .cloned()
            .collect();
        let estimate =
            crate::estimates::aggregate_for(self.profile, &selected, &[], &Default::default());
        crate::data_manager::RowInfo::from_state(state, estimate, false)
    }

    /// Group-header info combining section keys and map
    /// artifacts (Map, Terrain and Unfinished with Mesh Depth):
    /// worst status wins over the whole group, while time/size
    /// estimate only the currently selected keys/artifacts.
    /// Size is actual when present else the summed estimate,
    /// time is the slowest estimate.
    fn combined_info(
        &self,
        keys: &[&str],
        artifacts: &[atlas_core::map_artifacts::ArtifactRef],
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
        artifact_statuses: &atlas_core::map_artifacts::Statuses,
    ) -> crate::data_manager::RowInfo {
        let section_info = self.selected_keys_info(keys, statuses);
        if artifacts.is_empty() {
            return section_info;
        }
        let artifact_info = crate::map_imports::artifacts_info(
            self.profile,
            artifacts,
            Some(artifact_statuses),
            self.mesh_depth_resolution,
        );
        let status = if section_info.status == "Failed Import"
            || artifact_info.status == "Failed Import"
        {
            "Failed Import"
        } else if section_info.status == "Out of Date" || artifact_info.status == "Out of Date" {
            "Out of Date"
        } else if section_info.status == "Imported" && artifact_info.status == "Imported" {
            "Imported"
        } else if section_info.status == "Not Imported" && artifact_info.status == "Not Imported" {
            "Not Imported"
        } else {
            "Partial"
        };
        // Actual sizes are already in each info's size column
        // when present; estimates only fill the missing side.
        // Summing the two columns is not possible from text, so
        // recompute from states and estimates directly.
        let supported: Vec<&str> = crate::data_manager::parts_for_keys(self.profile, keys)
            .into_iter()
            .map(|part| part.key.as_str())
            .collect();
        let section_state = crate::data_manager::aggregate_state(statuses, &supported);
        let section_bytes = section_state.map_or(0, |state| state.bytes);
        let artifact_bytes: u64 = artifacts
            .iter()
            .filter_map(|artifact| artifact_statuses.get(artifact))
            .filter(|status| status.present)
            .map(|status| status.bytes)
            .sum();
        let supported_owned: Vec<String> = supported
            .iter()
            .filter(|key| self.setup_sections.contains(**key))
            .map(|key| key.to_string())
            .collect();
        let (estimate_bytes, estimate_seconds, unknown) = crate::estimates::aggregate_for(
            self.profile,
            &supported_owned,
            &[],
            &Default::default(),
        );
        let plan = atlas_core::map_artifacts::plan_import(artifacts, artifact_statuses, true);
        let (artifact_estimate_bytes, artifact_estimate_seconds, artifact_unknown) =
            crate::map_imports::plan_estimate(
                self.profile,
                &plan,
                artifact_statuses,
                "reimport",
                self.mesh_depth_resolution,
            );
        let actual = section_bytes + artifact_bytes;
        let size = if actual > 0 {
            crate::format::size_bytes(actual)
        } else if estimate_bytes + artifact_estimate_bytes > 0.0 {
            format!(
                "~{}",
                crate::estimates::size_range(estimate_bytes + artifact_estimate_bytes)
            )
        } else {
            "~1MB".into()
        };
        let seconds = estimate_seconds.max(artifact_estimate_seconds);
        let time = if seconds > 0.0 {
            let range = crate::estimates::time_range(seconds);
            let _ = (unknown, artifact_unknown);
            format!("~{range}")
        } else {
            "~1min".into()
        };
        crate::data_manager::RowInfo::new(status, time, size)
    }

    /// One selectable section row: checkbox, label, Status, Time
    /// and Size columns. Toggling applies dependency rules.
    fn section_row(
        &mut self,
        ui: &mut egui::Ui,
        part: &crate::data_manager::Part,
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
    ) -> bool {
        let info = self.keys_info(&[&part.key], statuses);
        let label = crate::data_manager::display_label(part).to_owned();
        let mut selected = self.setup_sections.contains(&part.key);
        let mut changed = false;
        crate::data_manager::columns_row(
            ui,
            &info,
            0.0,
            |ui, width| {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(width);
                        changed = crate::ui_polish::checkbox_row_compact(ui, &mut selected, &label)
                            .changed();
                    },
                );
            },
            |_| {},
        );
        if changed {
            crate::data_manager::toggle_setup_section(
                &mut self.setup_sections,
                self.profile,
                &part.key,
                selected,
            );
            self.save_selection();
        }
        changed
    }

    /// One informational component row: label and columns, no
    /// checkbox. Crafting and Base Planning components select
    /// through their group checkbox only.
    fn component_row(&self, ui: &mut egui::Ui, label: &str, info: &crate::data_manager::RowInfo) {
        crate::data_manager::columns_row(
            ui,
            info,
            0.0,
            |ui, width| {
                crate::ui_polish::list_label(ui, width, egui::RichText::new(label), label);
            },
            |_| {},
        );
    }

    /// Group card header: collapsing triangle, optional group
    /// checkbox, title, Status, Time and Size. Returns
    /// (open, group checkbox new value when toggled).
    fn group_header(
        &mut self,
        ui: &mut egui::Ui,
        key: &str,
        title: &str,
        default_open: bool,
        info: &crate::data_manager::RowInfo,
        group_checkbox: Option<bool>,
    ) -> (bool, Option<bool>) {
        let mut open = self.group_open(key, default_open);
        let mut checkbox_value = group_checkbox.unwrap_or(false);
        let mut checkbox_changed = false;
        let mut checkbox_rect = None;
        let mut toggle = false;
        let header = crate::data_manager::columns_row(
            ui,
            info,
            0.0,
            |ui, width| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    toggle = crate::data_manager::triangle_toggle(ui, open);
                    let title_width = (width - 18.0).max(24.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(title_width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(title_width);
                            if group_checkbox.is_some() {
                                let response = crate::ui_polish::checkbox_row_compact(
                                    ui,
                                    &mut checkbox_value,
                                    egui::RichText::new(title).strong(),
                                );
                                checkbox_rect = Some(response.rect);
                                checkbox_changed = response.changed();
                            } else {
                                crate::ui_polish::list_label(
                                    ui,
                                    title_width,
                                    egui::RichText::new(title).strong(),
                                    title,
                                );
                            }
                        },
                    );
                });
            },
            |_| {},
        );
        let excluded: Vec<egui::Rect> = checkbox_rect.into_iter().collect();
        if toggle || crate::data_manager::header_row_clicked(ui, header.rect, &excluded) {
            open = !open;
            self.open_groups.insert(key.to_owned(), open);
        }
        (open, checkbox_changed.then_some(checkbox_value))
    }

    /// Selectable-rows group card (Tools, Encyclopedia, Events).
    fn section_group(
        &mut self,
        ui: &mut egui::Ui,
        key: &str,
        title: &str,
        keys: &[&str],
        default_open: bool,
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
    ) {
        let info = self.selected_keys_info(keys, statuses);
        crate::ui_polish::card_compact(ui, |ui| {
            let (open, _) = self.group_header(ui, key, title, default_open, &info, None);
            if open {
                for part in crate::data_manager::parts_for_keys(self.profile, keys) {
                    self.section_row(ui, part, statuses);
                }
            }
        });
    }

    /// Crafting: group checkbox, component list collapsed and
    /// non-selectable by default.
    fn crafting_group(
        &mut self,
        ui: &mut egui::Ui,
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
    ) {
        let keys = &crate::data_manager::CRAFTING_KEYS;
        let info = self.selected_keys_info(keys, statuses);
        let selected = keys.iter().all(|key| self.setup_sections.contains(*key));
        crate::ui_polish::card_compact(ui, |ui| {
            let (open, toggled) =
                self.group_header(ui, "crafting", "Crafting", false, &info, Some(selected));
            if let Some(value) = toggled {
                for key in keys {
                    crate::data_manager::toggle_setup_section(
                        &mut self.setup_sections,
                        self.profile,
                        key,
                        value,
                    );
                }
                self.save_selection();
            }
            if open {
                for part in crate::data_manager::parts_for_keys(self.profile, keys) {
                    let info = self.keys_info(&[&part.key], statuses);
                    self.component_row(ui, crate::data_manager::display_label(part), &info);
                }
            }
        });
    }

    /// Base Planning: group checkbox, Builder Catalogue,
    /// Placement Rules and Models collapsed and non-selectable.
    fn base_group(
        &mut self,
        ui: &mut egui::Ui,
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
    ) {
        let info = self.selected_keys_info(&crate::data_manager::BASE_KEYS, statuses);
        let selected = crate::data_manager::BASE_KEYS
            .iter()
            .all(|key| self.setup_sections.contains(*key));
        crate::ui_polish::card_compact(ui, |ui| {
            let (open, toggled) = self.group_header(
                ui,
                "base-planning",
                "Base Planning",
                false,
                &info,
                Some(selected),
            );
            if let Some(value) = toggled {
                for key in crate::data_manager::BASE_KEYS {
                    crate::data_manager::toggle_setup_section(
                        &mut self.setup_sections,
                        self.profile,
                        key,
                        value,
                    );
                }
                self.save_selection();
            }
            if open {
                // Real sections with real status, time and size.
                for part in crate::data_manager::parts_for_keys(
                    self.profile,
                    &crate::data_manager::BASE_KEYS,
                ) {
                    self.section_row(ui, part, statuses);
                }
            }
        });
    }

    /// Collapsed Unfinished card: one row each for Precursor
    /// Arch Links, Brine Pools and the model sections, plus Mesh
    /// Depth while its feature is enabled. All default off.
    fn unfinished_group(
        &mut self,
        ui: &mut egui::Ui,
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
        artifact_statuses: &atlas_core::map_artifacts::Statuses,
    ) {
        let keys = &crate::data_manager::UNFINISHED_KEYS;
        let mesh_depth_artifacts: Vec<_> = if self.mesh_depth_feature {
            self.selection.mesh_depth_pairs()
        } else {
            Vec::new()
        };
        let info = self.combined_info(keys, &mesh_depth_artifacts, statuses, artifact_statuses);
        crate::ui_polish::card_compact(ui, |ui| {
            let (open, _) = self.group_header(ui, "unfinished", "Unfinished", false, &info, None);
            if open {
                for part in crate::data_manager::parts_for_keys(self.profile, keys) {
                    self.section_row(ui, part, statuses);
                }
                if self.mesh_depth_feature {
                    let artifacts = if mesh_depth_artifacts.is_empty() {
                        vec![atlas_core::map_artifacts::ArtifactRef::mesh_depth(
                            atlas_core::map_artifacts::DEFAULT_MESH_ID,
                            atlas_core::map_artifacts::DEFAULT_GRID_ID,
                        )]
                    } else {
                        mesh_depth_artifacts.clone()
                    };
                    let info = crate::map_imports::artifacts_info(
                        self.profile,
                        &artifacts,
                        Some(artifact_statuses),
                        self.mesh_depth_resolution,
                    );
                    let mut selected = !self.selection.mesh_depth.is_empty();
                    let mut changed = false;
                    crate::data_manager::columns_row(
                        ui,
                        &info,
                        0.0,
                        |ui, width| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(width, 0.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_width(width);
                                    changed = crate::ui_polish::checkbox_row_compact(
                                        ui,
                                        &mut selected,
                                        "Mesh Depth",
                                    )
                                    .changed();
                                },
                            );
                        },
                        |_| {},
                    );
                    if changed {
                        if selected {
                            // Mesh Depth follows the selected
                            // meshes, or Full Terrain 1 m, and
                            // seeds their grids, Map Objects and
                            // Map Overlays.
                            let meshes: Vec<String> = if self.selection.meshes.is_empty() {
                                vec![atlas_core::map_artifacts::DEFAULT_MESH_ID.to_owned()]
                            } else {
                                self.selection.meshes.iter().cloned().collect()
                            };
                            for mesh in &meshes {
                                self.selection.mesh_depth.insert(mesh.clone());
                                self.selection.meshes.insert(mesh.clone());
                                if let Some(grid) = atlas_core::map_artifacts::grid_id_for(mesh) {
                                    self.selection.grids.insert(grid);
                                }
                            }
                            self.seed_map_sections();
                        } else {
                            self.selection.mesh_depth.clear();
                        }
                        self.save_selection();
                    }
                    self.mesh_depth_controls(ui);
                }
            }
        });
    }

    /// Checking a grid, mesh, mapping or Mesh Depth auto-selects
    /// Map Objects and Map Overlays.
    fn seed_map_sections(&mut self) {
        for part in crate::data_manager::parts_for_keys(
            self.profile,
            &crate::data_manager::MAP_OBJECTS_KEYS,
        ) {
            self.setup_sections.insert(part.key.clone());
        }
        for part in crate::data_manager::parts_for_keys(
            self.profile,
            &crate::data_manager::MAP_OVERLAYS_KEYS,
        ) {
            self.setup_sections.insert(part.key.clone());
        }
    }

    /// Mesh Depth resolution and memory budget. The per-mesh
    /// opt-in lives in the modular selection controls and Import
    /// Data rows; this only sizes generation. Shown only while
    /// Mesh Depth is on.
    fn mesh_depth_controls(&mut self, ui: &mut egui::Ui) {
        if !self.mesh_depth_feature || !self.mesh_depth_applies() {
            return;
        }
        if !self.mesh_depth_opted_in() && !matches!(self.mode, ImportMode::Full) {
            return;
        }
        if !matches!(self.mode, ImportMode::Full) {
            ui.separator();
            ui.strong("Mesh Depth");
        }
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
        let (mesh_depth_bytes, mesh_depth_seconds) =
            crate::estimates::mesh_depth(self.mesh_depth_resolution);
        ui.weak(format!(
            "{} per Mesh",
            crate::estimates::option_estimate(mesh_depth_bytes, mesh_depth_seconds)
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
        // Dependent mappings regenerate on reimport; Mesh Depth
        // never does silently, only when explicitly selected.
        self.regenerate_dependents = true;
        if let ImportMode::Profile(request) = &mut self.mode {
            request.regenerate_dependents = true;
        }
        let deletion =
            matches!(&self.mode, ImportMode::Profile(request) if request.action == "delete");
        let game = if deletion {
            Ok(PathBuf::new())
        } else {
            normalize_game_for(self.profile, Path::new(&self.game))
        };
        match game {
            Err(error) => self.error = Some(error.into()),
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
                    basic: (matches!(self.mode, ImportMode::Full)
                        && self.basic_available
                        && self.basic_view
                        && !self.advanced_edited)
                        .then(|| {
                            (
                                match self.basic_preset {
                                    BasicPreset::Low => "low",
                                    BasicPreset::Standard => "standard",
                                    BasicPreset::High => "ultra",
                                }
                                .to_owned(),
                                [
                                    "crafting",
                                    "base-planning",
                                    "tools",
                                    "encyclopedia",
                                    "events",
                                ]
                                .iter()
                                .zip(self.basic_cards)
                                .map(|(card, enabled)| (card.to_string(), enabled))
                                .collect(),
                            )
                        }),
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
            ImportMode::Sections(keys) => {
                keys.iter().any(|key| crate::data_manager::affects_map(key))
            }
            ImportMode::DebugScript(script_id) => {
                crate::debug_import_menu::default_artifact_ref(script_id).is_some()
                    || crate::import_registry::registry()
                        .scripts
                        .iter()
                        .find(|script| &script.id == script_id)
                        .and_then(|script| script.section.as_deref())
                        .is_some_and(crate::data_manager::affects_map)
            }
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
                    // Indeterminate sub-operation detail does not restart
                    // the one job clock or erase forecast overall progress.
                    if self.scripts.is_none() {
                        self.progress = f32::NAN;
                    }
                    if self.started.is_none() {
                        self.started = Some(std::time::Instant::now());
                    }
                }
                Message::Progress(value) => {
                    if self.started.is_none() {
                        self.started = Some(std::time::Instant::now());
                    }
                    self.progress = value.clamp(0., 1.);
                }
                Message::Log(line) => self.push(line),
                Message::Folder(path) => {
                    self.picking = false;
                    if let Some(path) = path {
                        self.game = path;
                        if normalize_game_for(self.profile, Path::new(&self.game)).is_ok() {
                            crate::persistence::save(
                                &self.state_dir().join("import-path.json"),
                                &self.game,
                            );
                        }
                    }
                }
                Message::DataFolder(path) => {
                    self.picking_data_folder = false;
                    if let Some(path) = path {
                        self.data_folder = path;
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
                    self.finished = true;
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
                let sections: Vec<String> = self.setup_sections.iter().cloned().collect();
                let section_statuses = crate::data_manager::section_statuses_cached(
                    self.profile,
                    &crate::storage::data_dir_for(self.profile),
                );
                let imported_current: std::collections::BTreeSet<String> = sections
                    .iter()
                    .filter(|key| {
                        section_statuses.get(*key).is_some_and(|state| {
                            state.status == crate::data_manager::SectionStatus::Imported
                        })
                    })
                    .cloned()
                    .collect();
                // One combined DAG estimate for sections+artifacts
                // (shared intermediates and resource caps counted
                // once), plus bootstrap when a download is needed.
                let selections = crate::map_imports::plan_selections(&plan, &statuses, "import");
                let (bytes, seconds, unknown) = crate::estimates::aggregate_for_with_resolution(
                    self.profile,
                    &sections,
                    &selections,
                    &imported_current,
                    self.mesh_depth_resolution,
                );
                let tools_ready = app_dir().join("tools/tool-config.json").is_file();
                let (bootstrap_bytes, bootstrap_seconds, bootstrap_unknown) =
                    crate::estimates::bootstrap(self.download && !tools_ready);
                (
                    bytes + bootstrap_bytes,
                    seconds + bootstrap_seconds,
                    unknown || bootstrap_unknown,
                )
            }
            ImportMode::Section(key) => {
                if matches!(key.as_str(), "map" | "all") {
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
                // Group and composite keys aggregate their exact
                // parts; unknown parts stay flagged.
                let valid: std::collections::BTreeSet<String> =
                    crate::data_manager::setup_parts(self.profile)
                        .into_iter()
                        .map(|part| part.key.clone())
                        .collect();
                let members: Vec<String> =
                    crate::data_manager::section_option_keys(self.profile, key)
                        .into_iter()
                        .filter(|member| valid.contains(member))
                        .collect();
                crate::estimates::aggregate_for(self.profile, &members, &[], &Default::default())
            }
            ImportMode::Sections(sections) => crate::estimates::aggregate_for(
                self.profile,
                &sections.iter().cloned().collect::<Vec<_>>(),
                &[],
                &Default::default(),
            ),
            ImportMode::Encyclopedia => crate::estimates::aggregate_for(
                self.profile,
                &crate::data_manager::member_section_keys(self.profile, "encyclopedia"),
                &[],
                &Default::default(),
            ),
            ImportMode::Crafting => crate::estimates::aggregate_for(
                self.profile,
                &crate::data_manager::member_section_keys(self.profile, "crafting"),
                &[],
                &Default::default(),
            ),
            ImportMode::Events => crate::estimates::aggregate_for(
                self.profile,
                &crate::data_manager::member_section_keys(self.profile, "events"),
                &[],
                &Default::default(),
            ),
            // The Debug Import Menu shows actual sizes and no
            // time estimates; the debug job footer hides its
            // estimate line entirely.
            ImportMode::DebugScript(_) => (0., 0., true),
        }
    }
    pub fn has_activity(&self) -> bool {
        self.running || !self.logs.is_empty() || self.error.is_some() || self.ready
    }
    /// Open this job's progress and log details. Basic Setup shows
    /// the log view; other modes show the progress view instead of
    /// the options form.
    pub fn show_details(&mut self) {
        if self.basic_available && matches!(self.mode, ImportMode::Full) {
            self.basic_view = true;
            self.basic_show_log = true;
        } else {
            self.show_options = false;
        }
    }
    /// Dismiss a finished job's status-bar entry without navigating
    /// away from the current screen. The log file remains on disk.
    pub fn dismiss_finished(&mut self) {
        if self.running {
            return;
        }
        self.logs.clear();
        self.log_lines_total = 0;
        self.error = None;
        self.ready = false;
        self.finished = false;
        self.scripts = None;
        self.basic_show_log = false;
    }
    fn job_title(&self) -> String {
        match &self.mode {
            ImportMode::Profile(request) => {
                let action = match request.action.as_str() {
                    "import" => "Import",
                    "reimport" => "Reimport",
                    "delete" => "Delete",
                    "generate" => "Generate",
                    _ => "Import",
                };
                format!("{}, {action}", request.title())
            }
            ImportMode::Section(key) if key == "tools" => "Tools".into(),
            ImportMode::Section(key) if key == "map-objects" => "Map Objects".into(),
            ImportMode::Section(key) if key == "map-overlays" => "Map Overlays".into(),
            ImportMode::Sections(keys)
                if crate::data_manager::parts_for_keys(
                    self.profile,
                    &crate::data_manager::MAP_OBJECTS_KEYS,
                )
                .iter()
                .all(|part| keys.contains(&part.key)) =>
            {
                "Map Objects".into()
            }
            ImportMode::Sections(keys)
                if crate::data_manager::parts_for_keys(
                    self.profile,
                    &crate::data_manager::MAP_OVERLAYS_KEYS,
                )
                .iter()
                .all(|part| keys.contains(&part.key)) =>
            {
                "Map Overlays".into()
            }
            ImportMode::Sections(_) => "Import Data".into(),
            ImportMode::Section(key) => crate::data_manager::parts_for(self.profile)
                .into_iter()
                .find(|p| p.key == *key)
                .map(|p| p.label.clone())
                .unwrap_or_else(|| match key.as_str() {
                    "all" => "All Default Sections".to_owned(),
                    "map" => "Map Features".to_owned(),
                    "unfinished" => "Unfinished".to_owned(),
                    _ => "Import Data".to_owned(),
                }),
            ImportMode::DebugScript(script_id) => crate::import_registry::registry()
                .scripts
                .iter()
                .find(|script| &script.id == script_id)
                .map(|script| format!("{} ({})", script.purpose, script.id))
                .unwrap_or_else(|| script_id.clone()),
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
        let eta = if self.running && !self.queued {
            if self.scripts.is_some() {
                format!(", {}", self.eta_text())
            } else if self.progress.is_finite() {
                self.started
                    .map(|t| format!(", {}", crate::estimates::remaining(t, self.progress)))
                    .unwrap_or_default()
            } else {
                String::new()
            }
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
    /// (label, state, fraction, detail) per planned step from
    /// script telemetry. Fraction is `None` while a running step
    /// has no real completed/total count yet: it shows Running
    /// rather than an invented percentage.
    fn steps(&self) -> Vec<(String, String, Option<f32>, Option<String>)> {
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
                            step["fraction"]
                                .as_f64()
                                .map(|fraction| (fraction as f32).clamp(0., 1.)),
                            step["detail"].as_str().map(str::to_owned),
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
        let done = steps
            .iter()
            .filter(|(_, state, _, _)| state == "done")
            .count();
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
                            .show_tooltip_when_elided(false)
                            .halign(egui::Align::Max),
                    )
                    .hover_text_once(eta);
                });
            }
        });
        // Percentage inside the bar at the left, matching Basic
        // Setup and the bottom status bar.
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
        let done: Vec<_> = steps.iter().filter(|(_, s, _, _)| s == "done").collect();
        let active: Vec<_> = steps.iter().filter(|(_, s, _, _)| s == "active").collect();
        let pending: Vec<_> = steps.iter().filter(|(_, s, _, _)| s == "pending").collect();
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
                for (label, _, _, _) in &done {
                    ui.weak(label.as_str());
                }
            });
        }
        for (label, _, fraction, detail) in &active {
            let status = match (fraction, detail) {
                (Some(fraction), Some(detail)) => {
                    format!("{}%, {detail}", (fraction * 100.) as usize)
                }
                (Some(fraction), None) => format!("{}%", (fraction * 100.) as usize),
                (None, _) => "Running".to_owned(),
            };
            crate::ui_polish::bar_row(
                ui,
                Some(label),
                *fraction,
                &status,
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
            let names: Vec<_> = pending
                .iter()
                .map(|(label, _, _, _)| label.as_str())
                .collect();
            let next = format!("Next: {}", names.join(", "));
            ui.add(
                egui::Label::new(egui::RichText::new(&next).weak())
                    .truncate()
                    .show_tooltip_when_elided(false),
            )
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
        // Bounded pane: the whole progress screen scrolls
        // vertically, so the log must not claim unbounded height
        // inside that scroll area (nor push steps off-screen).
        let height = ui.available_height().clamp(80., 480.);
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
    fn failure_banner(&self, ui: &mut egui::Ui, show_go_to_log: bool) -> bool {
        let Some(error) = &self.error else {
            return false;
        };
        let mut go_to_log = false;
        egui::Frame::new()
            .fill(crate::ui_polish::RED().gamma_multiply(0.14))
            .stroke(egui::Stroke::new(1_f32, crate::ui_polish::RED()))
            .inner_margin(crate::ui_polish::SPACE_SM)
            .corner_radius(crate::ui_polish::CARD_RADIUS)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&error.title)
                                .strong()
                                .color(crate::ui_polish::RED()),
                        )
                        .halign(egui::Align::Min),
                    );
                    if !error.failed_items.is_empty() {
                        crate::ui_polish::badge(
                            ui,
                            &format!(
                                "{} {}",
                                error.failed_items.len(),
                                if error.failed_items.len() == 1 {
                                    "Section"
                                } else {
                                    "Sections"
                                }
                            ),
                            crate::ui_polish::RED(),
                        );
                    }
                    if !error.root_causes.is_empty() {
                        crate::ui_polish::badge(
                            ui,
                            &format!(
                                "{} {}",
                                error.root_causes.len(),
                                if error.root_causes.len() == 1 {
                                    "Cause"
                                } else {
                                    "Causes"
                                }
                            ),
                            crate::ui_polish::RED(),
                        );
                    }
                    if show_go_to_log && ui.button("Go to Log").clicked() {
                        go_to_log = true;
                    }
                });
                egui::ScrollArea::vertical()
                    .id_salt("import-failure-summary")
                    .max_height(96.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if error.root_causes.is_empty() {
                            ui.add(
                                egui::Label::new(&error.message)
                                    .wrap()
                                    .halign(egui::Align::Min),
                            );
                        } else {
                            for (cause, affected) in &error.root_causes {
                                let text = if *affected > 1 {
                                    format!("• {cause} ({affected} affected)")
                                } else {
                                    format!("• {cause}")
                                };
                                ui.add(egui::Label::new(text).wrap().halign(egui::Align::Min));
                            }
                        }
                        if !error.failed_items.is_empty() {
                            ui.add(
                                egui::Label::new(format!(
                                    "Failed: {}",
                                    error.failed_items.join(", ")
                                ))
                                .wrap()
                                .halign(egui::Align::Min),
                            );
                        }
                    });
            });
        go_to_log
    }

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
                Some("Current Operation"),
                fraction,
                &status,
                crate::ui_polish::BAR_HEIGHT,
            );
            if let Some(message) = self.logs.back() {
                ui.add(
                    egui::Label::new(message.as_str())
                        .truncate()
                        .show_tooltip_when_elided(false),
                )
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
        self.failure_banner(ui, false);
        if !self.running && !self.basic_available && ui.button("Change Options").clicked() {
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
            if self.scripts.is_some() {
                self.eta_text()
            } else if self.progress.is_finite() {
                self.started
                    .map(|t| crate::estimates::remaining(t, self.progress))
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
    /// Prominent footer button label for this job.
    fn primary_action_label(&mut self) -> &'static str {
        match &self.mode {
            ImportMode::Profile(request) if request.action == "delete" => "Delete\u{2026}",
            ImportMode::Profile(request) if request.action == "generate" => "Generate",
            ImportMode::Profile(request) if request.action == "reimport" => "Reimport",
            ImportMode::Profile(_) => "Import",
            ImportMode::Section(key)
                if crate::import_failures::failed_in_state(&self.state_dir(), key) =>
            {
                "Import"
            }
            ImportMode::DebugScript(_) => "Import",
            _ => {
                // Reimport once any selected data is already
                // imported; Import on a fresh dataset.
                let statuses = crate::data_manager::section_statuses_cached(
                    self.profile,
                    &crate::storage::data_dir_for(self.profile),
                );
                if statuses
                    .values()
                    .any(|state| state.status != crate::data_manager::SectionStatus::NotImported)
                {
                    "Reimport"
                } else {
                    "Import"
                }
            }
        }
    }

    pub fn ui(&mut self, ctx: &egui::Context) {
        if self.statuses_refreshing {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        self.poll();
        // Import Data imports start immediately, with no
        // confirmation or plan list. A validation failure opens
        // the Setup options form with the error instead.
        if self.auto_start && !self.running {
            self.auto_start = false;
            self.start(ctx);
            if !self.running && self.error.is_some() {
                self.show_options = true;
            }
        }
        // Basic Setup is the default first-setup screen; its log
        // view is the existing progress view with a way back.
        if self.basic_available && self.basic_view && matches!(self.mode, ImportMode::Full) {
            if self.basic_show_log
                && (self.running || !self.logs.is_empty() || self.error.is_some())
            {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::ui_polish::dashboard_scroll(ui, "import-progress-scroll", |ui| {
                        if ui.button("Back to Basic Setup").clicked() {
                            self.basic_show_log = false;
                        }
                        ui.separator();
                        self.progress_view(ui, ctx);
                    });
                });
            } else {
                self.basic_show_log = false;
                self.basic_ui(ctx);
            }
            return;
        }
        // A failed import stays on the progress view (error, stopped
        // steps, log) until the user chooses to change options; it
        // must not silently fall back to the options form.
        if self.running || ((!self.logs.is_empty() || self.error.is_some()) && !self.show_options) {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::ui_polish::dashboard_scroll(ui, "import-progress-scroll", |ui| {
                    if ui.button("Back").clicked() {
                        if self.basic_available && matches!(self.mode, ImportMode::Full) {
                            self.return_to_basic();
                            self.show_options = false;
                        } else {
                            self.back_requested = true;
                        }
                    }
                    ui.separator();
                    self.progress_view(ui, ctx);
                });
            });
            return;
        }
        // Options form: sticky header and footer around one
        // full-width column of cards that scrolls vertically. A
        // map-import deletion asks once, in the
        // confirmation dialog on entry; cancelling goes Back.
        let explicit_ready = self.mesh_depth_explicit()
            && self
                .artifact_plan()
                .is_some_and(|(_, plan)| plan.prerequisites.is_empty());
        egui::TopBottomPanel::top("setup-header").show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = crate::ui_polish::SPACE_XS;
            // One header row: the folder path truncates so the
            // title, Reset Defaults and top-right Basic Setup
            // button keep their places without wrapping.
            ui.horizontal(|ui| {
                let basic_setup = self.basic_available && matches!(self.mode, ImportMode::Full);
                if !basic_setup && ui.button("Back").clicked() {
                    self.back_requested = true;
                }
                // Extend, not the wrapping heading: a wrap-mode
                // label in a wrapped row allocates the full row
                // width and paints over neighbouring controls.
                ui.add(
                    egui::Label::new(egui::RichText::new(self.mode.title()).heading())
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
                if matches!(self.mode, ImportMode::Full)
                    && !self.running
                    && ui.button("Reset Defaults").clicked()
                {
                    self.reset_defaults();
                }
                let imported_folder = format!(
                    "Imported Data Folder: {}",
                    crate::storage::data_dir_for(self.profile).display()
                );
                if basic_setup {
                    // Basic Setup mirrors Advanced Setup on the
                    // Basic screen: top-right, explicitly opening
                    // Basic. Reserve its width so the folder path
                    // truncates instead of painting under it.
                    let reserved = crate::ui_polish::button_width(ui, "Basic Setup")
                        + ui.spacing().item_spacing.x;
                    let path_width = (ui.available_width() - reserved).max(0.);
                    crate::ui_polish::truncated_label(
                        ui,
                        path_width,
                        egui::RichText::new(&imported_folder).weak(),
                        &imported_folder,
                    );
                    let mut basic_clicked = false;
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        basic_clicked = ui.button("Basic Setup").clicked();
                    });
                    if basic_clicked {
                        // Returning to Basic reapplies the
                        // displayed preset/cards exactly; Advanced
                        // edits never ride along invisibly.
                        self.return_to_basic();
                    }
                } else {
                    crate::ui_polish::path_label(ui, &imported_folder);
                }
            });
            if !explicit_ready {
                ui.add_enabled_ui(!self.running, |ui| {
                    // Label inline when wide; stacked above the
                    // field when narrow so the field keeps room.
                    let inline_label = ui.available_width() >= 760.0;
                    if !inline_label {
                        ui.label(format!("{} Game Installation", self.profile.label()));
                    }
                    ui.horizontal(|ui| {
                        if inline_label {
                            ui.label(format!("{} Game Installation", self.profile.label()));
                        }
                        let reserved = crate::ui_polish::button_width(ui, "Choose Folder…")
                            + ui.spacing().item_spacing.x;
                        crate::ui_polish::path_field(
                            ui,
                            &mut self.game,
                            reserved,
                            Some("Game Installation folder or game application"),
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
        });
        egui::TopBottomPanel::bottom("setup-footer").show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = crate::ui_polish::SPACE_XS;
            if self.failure_banner(ui, true) {
                self.show_options = false;
                self.basic_show_log = true;
            }
            ui.add_enabled_ui(!self.running, |ui| {
                let action = self.primary_action_label();
                let (bytes, seconds, unknown) = self.estimate();
                let deleting = matches!(
                    &self.mode,
                    ImportMode::Profile(request) if request.action == "delete"
                );
                // Plain Advanced footer: action and total on the
                // left, in the pre-rework toolbar style. The centred
                // prominent button belongs to Basic Setup only.
                let mut start_clicked = false;
                ui.horizontal_wrapped(|ui| {
                    let start = if deleting {
                        ui.add(crate::ui_polish::danger_button(action))
                    } else {
                        ui.button(action)
                    };
                    start_clicked = start.clicked();
                    if !deleting && !matches!(self.mode, ImportMode::DebugScript(_)) {
                        let _ = unknown;
                        let estimate = crate::estimates::total_estimate(bytes, seconds);
                        ui.weak(estimate);
                    }
                });
                // Bottom toolbar: download-tools checkbox and Tool
                // Locations, reserving the floating game
                // switcher's corner so nothing overlaps it.
                if !explicit_ready {
                    let width = (ui.available_width()
                        - crate::game_profile::switcher_width())
                    .max(24.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width);
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut self.download, "Download Extraction Tools")
                                    .hover_text_once(
                                        "Download missing extraction tools, Atlas's private Python runtime and Python packages.",
                                    );
                            });
                            crate::ui_polish::collapsing_header(ui, "Tool Locations").show(
                                ui,
                                |ui| {
                                    ui.weak("Blank Uses Automatic Setup").hover_text_once(
                                        "Leave Python blank for automatic setup. Leave AssetStudio and .NET blank to use the private tools cache or an installed runtime.",
                                    );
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
                                for line in crate::map_imports::plan_lines(plan, plan_action) {
                                    ui.label(line);
                                }
                            }
                            ui.colored_label(crate::ui_polish::RED(), "Selected Artifacts Only")
                                .hover_text_once(
                                    "Only the selected artifacts are deleted. Dependents are kept and become unavailable.",
                                );
                            crate::ui_polish::button_group(ui, |ui| {
                                if ui.button("Cancel").clicked() {
                                    cancelled = true;
                                }
                                let confirm =
                                    ui.add(crate::ui_polish::danger_button("Delete Map Data"));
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
                        self.back_requested = true;
                    }
                }
            });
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
                                if matches!(&self.mode, ImportMode::Section(key) if ["map", "all"].contains(&key.as_str())) {
                                    crate::ui_polish::labelled_combo_box(
                                        ui,
                                        "Terrain Source",
                                        if self.terrain_full {
                                            "Full Terrain"
                                        } else {
                                            "Scanner Terrain"
                                        },
                                        |ui| {
                                            if self.profile.capabilities().scanner_terrain {
                                                ui.selectable_value(
                                                    &mut self.terrain_full,
                                                    false,
                                                    "Scanner Terrain",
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
                                    ui.colored_label(
                                        crate::ui_polish::RED(),
                                        "Selected Artifacts Only",
                                    )
                                    .hover_text_once(
                                        "Only the selected artifacts are deleted. Dependents are kept.",
                                    );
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

    /// Return to Basic Setup: the displayed preset/cards are
    /// reapplied exactly, discarding Advanced edits, so what
    /// Basic shows is always what Start imports.
    fn return_to_basic(&mut self) {
        self.advanced_edited = false;
        self.basic_snapshot = None;
        self.apply_basic_selection();
        self.basic_view = true;
        self.basic_show_log = false;
    }

    /// Reset Defaults: fresh Advanced selection and Standard/all
    /// Basic cards, with no Advanced snapshot left to diverge.
    fn reset_defaults(&mut self) {
        self.selection = atlas_core::map_artifacts::Selection::fresh(self.profile);
        self.setup_sections = crate::data_manager::default_setup_sections(self.profile);
        self.basic_preset = BasicPreset::Standard;
        self.basic_cards = [true; 5];
        self.advanced_edited = false;
        self.basic_snapshot = None;
        self.open_groups.clear();
        self.save_selection();
    }

    /// Apply the Basic preset and data cards exactly: Map
    /// Objects and ordinary Map Overlays always, never
    /// Unfinished (Precursor Arch Links and Brine Pools included),
    /// required tools auto-download.
    fn apply_basic_selection(&mut self) {
        let below_zero = self.below_zero();
        let (grid, mesh, palette, mapping): (&str, &str, bool, Option<&str>) =
            match (self.basic_preset, below_zero) {
                (BasicPreset::Low, false) => ("mini2-4m", "mini2-4m", false, None),
                (BasicPreset::Low, true) => ("full-4m", "full-4m", true, Some("full-4m")),
                (BasicPreset::Standard, _) => ("full-1m", "full-1m", true, Some("full-1m")),
                (BasicPreset::High, _) => ("full-1m", "full-quarter", true, Some("full-quarter")),
            };
        self.selection = atlas_core::map_artifacts::Selection {
            grids: [grid.to_owned()].into_iter().collect(),
            meshes: [mesh.to_owned()].into_iter().collect(),
            palette,
            mappings: mapping
                .map(|id| [id.to_owned()].into_iter().collect())
                .unwrap_or_default(),
            mesh_depth: Default::default(),
        };
        let mut sections = std::collections::BTreeSet::new();
        let add = |sections: &mut std::collections::BTreeSet<String>, keys: &[&str]| {
            for part in crate::data_manager::parts_for_keys(self.profile, keys) {
                crate::data_manager::toggle_setup_section(sections, self.profile, &part.key, true);
            }
        };
        add(&mut sections, &crate::data_manager::MAP_OBJECTS_KEYS);
        add(&mut sections, &crate::data_manager::MAP_OVERLAYS_KEYS);
        // Base and free-placement floor plans on the map need the
        // Builder Catalogue after every Basic import, even when the
        // Base Planning card is off.
        add(&mut sections, &["builder-catalogue"]);
        let cards: [&[&str]; 5] = [
            &crate::data_manager::CRAFTING_KEYS,
            &crate::data_manager::BASE_KEYS,
            &crate::data_manager::TOOLS_KEYS,
            &crate::data_manager::ENCYCLOPEDIA_KEYS,
            &crate::data_manager::EVENTS_KEYS,
        ];
        for (enabled, keys) in self.basic_cards.iter().zip(cards) {
            if *enabled {
                add(&mut sections, keys);
            }
        }
        self.setup_sections = sections;
        self.download = true;
    }

    fn basic_card_keys(index: usize) -> &'static [&'static str] {
        match index {
            0 => &crate::data_manager::CRAFTING_KEYS,
            1 => &crate::data_manager::BASE_KEYS,
            2 => &crate::data_manager::TOOLS_KEYS,
            3 => &crate::data_manager::ENCYCLOPEDIA_KEYS,
            _ => &crate::data_manager::EVENTS_KEYS,
        }
    }

    /// Aggregate badge state for a Basic card: Imported,
    /// Partial, Failed Import or Stale; None when absent.
    fn basic_card_state(&self, index: usize) -> Option<crate::data_manager::SectionStatus> {
        let statuses = crate::data_manager::section_statuses_cached(
            self.profile,
            &crate::storage::data_dir_for(self.profile),
        );
        let keys: Vec<&str> =
            crate::data_manager::parts_for_keys(self.profile, Self::basic_card_keys(index))
                .iter()
                .map(|part| part.key.as_str())
                .collect();
        crate::data_manager::aggregate_state(&statuses, &keys).map(|state| state.status)
    }

    fn basic_preset_state(
        &mut self,
        preset: BasicPreset,
    ) -> Option<crate::data_manager::SectionStatus> {
        use crate::data_manager::SectionStatus;
        let below_zero = self.below_zero();
        let (grid, mesh, palette, mapping): (&str, &str, bool, Option<&str>) =
            match (preset, below_zero) {
                (BasicPreset::Low, false) => ("mini2-4m", "mini2-4m", false, None),
                (BasicPreset::Low, true) => ("full-4m", "full-4m", true, Some("full-4m")),
                (BasicPreset::Standard, _) => ("full-1m", "full-1m", true, Some("full-1m")),
                (BasicPreset::High, _) => ("full-1m", "full-quarter", true, Some("full-quarter")),
            };
        let mut artifacts = vec![
            atlas_core::map_artifacts::ArtifactRef::grid(grid),
            atlas_core::map_artifacts::ArtifactRef::mesh(mesh),
        ];
        if palette {
            artifacts.push(atlas_core::map_artifacts::ArtifactRef::palette());
        }
        if let Some(mapping) = mapping {
            artifacts.push(atlas_core::map_artifacts::ArtifactRef::mapping(mapping));
        }
        let artifact_statuses = self.statuses();
        let statuses = crate::data_manager::section_statuses_cached(
            self.profile,
            &crate::storage::data_dir_for(self.profile),
        );
        let mut keys: Vec<&str> = crate::data_manager::MAP_OBJECTS_KEYS.to_vec();
        keys.extend(crate::data_manager::MAP_OVERLAYS_KEYS);
        let supported: Vec<&str> = crate::data_manager::parts_for_keys(self.profile, &keys)
            .iter()
            .map(|part| part.key.as_str())
            .collect();
        let section_state =
            crate::data_manager::aggregate_state(&statuses, &supported).map(|state| state.status);
        let artifact_failed = artifacts.iter().any(|artifact| {
            artifact_statuses
                .get(artifact)
                .is_some_and(|status| status.failed)
        });
        let artifact_present = artifacts.iter().any(|artifact| {
            artifact_statuses
                .get(artifact)
                .is_some_and(|status| status.present)
        });
        let artifacts_ready = artifacts
            .iter()
            .all(|artifact| artifact_statuses.usable(artifact));
        if artifact_failed || section_state == Some(SectionStatus::FailedImport) {
            Some(SectionStatus::FailedImport)
        } else if section_state == Some(SectionStatus::Stale) {
            Some(SectionStatus::Stale)
        } else if section_state == Some(SectionStatus::Imported) && artifacts_ready {
            Some(SectionStatus::Imported)
        } else if section_state.is_some() || artifact_present {
            Some(SectionStatus::Partial)
        } else {
            None
        }
    }

    /// Reimport when any selected Basic data is imported,
    /// partial, failed or stale (including a legacy dataset).
    fn basic_action_label(&mut self) -> &'static str {
        let preset = self.basic_preset;
        if self.legacy_reimport
            || self.basic_preset_state(preset).is_some()
            || (0..5).any(|index| self.basic_cards[index] && self.basic_card_state(index).is_some())
        {
            "Reimport"
        } else {
            "Import"
        }
    }

    fn basic_current_step(&self) -> String {
        if self.queued {
            return "Queued".into();
        }
        if let Some((label, _, _, _)) = self
            .steps()
            .into_iter()
            .find(|(_, state, _, _)| state == "active")
        {
            return label;
        }
        self.logs
            .back()
            .cloned()
            .unwrap_or_else(|| "Preparing".into())
    }

    /// Height needed by the tallest description in one card row at
    /// the row's actual column width. Reserving that height on every
    /// card keeps descriptions and the map resolution line aligned
    /// without fixing cards to an image ratio.
    fn basic_description_height(ui: &egui::Ui, descriptions: &[&str], columns: usize) -> f32 {
        let columns = columns.max(1);
        let spacing = ui.spacing().item_spacing.x * (columns - 1) as f32;
        let column_width = ((ui.available_width() - spacing) / columns as f32).max(24.0);
        let text_width = (column_width - 2.0 * crate::ui_polish::SPACE_SM).max(24.0);
        let font_id = egui::TextStyle::Body.resolve(ui.style());
        let color = ui.visuals().weak_text_color();
        descriptions
            .iter()
            .map(|description| {
                ui.ctx().fonts_mut(|fonts| {
                    fonts
                        .layout(
                            (*description).to_owned(),
                            font_id.clone(),
                            color,
                            text_width,
                        )
                        .size()
                        .y
                })
            })
            .fold(0.0, f32::max)
    }

    fn basic_description(ui: &mut egui::Ui, description: &str, height: f32) {
        let width = ui.available_width().max(24.0);
        ui.allocate_ui_with_layout(
            egui::vec2(width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(width);
                ui.weak(description);
            },
        );
    }

    /// Basic Setup: the default first-setup screen. One screen
    /// at normal desktop size, stacking and scrolling vertically
    /// when narrow, never a horizontal scrollbar.
    fn basic_ui(&mut self, ctx: &egui::Context) {
        let running = self.running;
        // Bottom area: prominent centred Import/Reimport with
        // the real total beneath, or the single overall progress
        // bar while running; Show Log far left of the toolbar.
        egui::TopBottomPanel::bottom("basic-footer").show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = crate::ui_polish::SPACE_XS;
            if running {
                let step = self.basic_current_step();
                ui.horizontal_wrapped(|ui| {
                    ui.strong(step);
                    ui.weak(self.eta_text());
                });
                let fraction = self.overall_fraction();
                let status = fraction.map_or_else(
                    || "Preparing…".to_owned(),
                    |fraction| format!("{}%", (fraction * 100.) as usize),
                );
                crate::ui_polish::bar_row(
                    ui,
                    None,
                    fraction,
                    &status,
                    crate::ui_polish::BAR_HEIGHT_LG,
                );
                ui.horizontal(|ui| {
                    if ui.button("Show Log").clicked() {
                        self.basic_show_log = true;
                    }
                    let cancel =
                        ui.add_enabled(!self.cancelling, egui::Button::new("Cancel Import"));
                    if cancel.clicked() {
                        self.request_cancel();
                    }
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            } else {
                if self.failure_banner(ui, true) {
                    self.basic_show_log = true;
                }
                let action = self.basic_action_label();
                let (bytes, seconds, unknown) = self.estimate();
                // Show Log sits far left of the same toolbar row as
                // the centred Import/Reimport button; the estimate
                // stays centred beneath it. No separate log row.
                let show_log = !self.logs.is_empty() || self.error.is_some();
                let button_height = crate::ui_polish::row_height(ui) * 1.3;
                let (row, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), button_height),
                    egui::Sense::hover(),
                );
                if show_log {
                    let width = crate::ui_polish::button_width(ui, "Show Log");
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(row.left(), row.center().y - button_height / 2.),
                        egui::vec2(width, button_height),
                    );
                    if ui.put(rect, egui::Button::new("Show Log")).clicked() {
                        self.basic_show_log = true;
                    }
                }
                let start_width = 280.0_f32.min(row.width().max(24.0));
                let start_rect = egui::Rect::from_center_size(
                    row.center(),
                    egui::vec2(start_width, button_height),
                );
                let start_clicked = ui
                    .put(
                        start_rect,
                        egui::Button::new(egui::RichText::new(action).strong()),
                    )
                    .clicked();
                let _ = unknown;
                let estimate = crate::estimates::total_estimate(bytes, seconds);
                ui.vertical_centered(|ui| {
                    ui.weak(estimate);
                });
                if start_clicked {
                    self.basic_start(ctx);
                }
            }
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_polish::dashboard_scroll(ui, "basic-setup-scroll", |ui| {
                ui.spacing_mut().item_spacing.y = crate::ui_polish::SPACE_SM;
                // Advanced Setup top-right. Basic Setup has no Back.
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(!running, egui::Button::new("Advanced Setup"))
                            .clicked()
                        {
                            self.basic_snapshot =
                                Some((self.setup_sections.clone(), self.selection.clone()));
                            self.basic_view = false;
                        }
                    });
                });
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("Set Up Atlas for {}", self.profile.label()))
                            .heading(),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                if self.legacy_reimport {
                    crate::ui_polish::badge(ui, "Reimport Required", crate::ui_polish::GOLD());
                }
                ui.add_enabled_ui(!running, |ui| {
                    ui.strong("Game Installation");
                    ui.horizontal(|ui| {
                        let reserved = crate::ui_polish::button_width(ui, "Browse")
                            + ui.spacing().item_spacing.x;
                        crate::ui_polish::path_field(
                            ui,
                            &mut self.game,
                            reserved,
                            Some(&format!(
                                "Select your {} game installation",
                                self.profile.label()
                            )),
                        );
                        let browse = ui.add_enabled(!self.picking, egui::Button::new("Browse"));
                        if browse.clicked() {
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
                    ui.strong("Imported Data Folder");
                    ui.horizontal(|ui| {
                        let reserved = crate::ui_polish::button_width(ui, "Browse")
                            + ui.spacing().item_spacing.x;
                        crate::ui_polish::path_field(ui, &mut self.data_folder, reserved, None);
                        let browse =
                            ui.add_enabled(!self.picking_data_folder, egui::Button::new("Browse"));
                        if browse.clicked() {
                            self.picking_data_folder = true;
                            let tx = self.sender.clone();
                            let ctx = ctx.clone();
                            thread::spawn(move || {
                                let _ = tx.send(Message::DataFolder(
                                    crate::dialogs::pick(crate::dialogs::Kind::DataFolder)
                                        .ok()
                                        .flatten(),
                                ));
                                ctx.request_repaint();
                            });
                        }
                    });
                    self.basic_resolution_cards(ui);
                    self.basic_data_cards(ui);
                });
            });
        });
    }

    fn basic_resolution_cards(&mut self, ui: &mut egui::Ui) {
        crate::ui_polish::card(ui, |ui| {
            ui.strong("Choose Map Detail");
            let below_zero = self.below_zero();
            let presets = [
                (BasicPreset::Low, "Low", "4 m / pixel"),
                (BasicPreset::Standard, "Standard", "1 m / pixel"),
                (BasicPreset::High, "High", "¼ m / pixel"),
            ];
            let attempted = self.basic_attempted_preset.unwrap_or(self.basic_preset);
            let imported: Vec<Option<crate::data_manager::SectionStatus>> = presets
                .iter()
                .map(|(preset, ..)| {
                    self.basic_preset_state(*preset).filter(|state| {
                        *preset == attempted
                            || *state != crate::data_manager::SectionStatus::FailedImport
                    })
                })
                .collect();
            let columns = if ui.available_width() >= 760.0 { 3 } else { 1 };
            let descriptions =
                presets.map(|(preset, ..)| basic_map_description(preset, below_zero));
            let description_height = if columns == 1 {
                0.0
            } else {
                Self::basic_description_height(ui, &descriptions, columns)
            };
            let mut chosen = None;
            ui.columns(columns, |cols| {
                for (index, ((preset, label, resolution), col)) in
                    presets.iter().zip(cols.iter_mut()).enumerate()
                {
                    let selected = self.basic_preset == *preset;
                    let response = egui::Frame::new()
                        .fill(crate::ui_polish::CARD_FILL())
                        .stroke(egui::Stroke::new(
                            if selected { 2_f32 } else { 1_f32 },
                            if selected {
                                crate::ui_polish::ACCENT()
                            } else {
                                crate::ui_polish::CARD_STROKE()
                            },
                        ))
                        .inner_margin(crate::ui_polish::SPACE_SM)
                        .corner_radius(crate::ui_polish::CARD_RADIUS)
                        .show(col, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                let _ = ui.radio(selected, *label);
                                if let Some(state) = imported[index] {
                                    crate::ui_polish::badge(
                                        ui,
                                        state.label(),
                                        match state {
                                            crate::data_manager::SectionStatus::Imported => {
                                                crate::ui_polish::GREEN()
                                            }
                                            crate::data_manager::SectionStatus::FailedImport => {
                                                crate::ui_polish::RED()
                                            }
                                            _ => crate::ui_polish::GOLD(),
                                        },
                                    );
                                }
                            });
                            if columns == 1 {
                                ui.weak(descriptions[index]);
                            } else {
                                Self::basic_description(
                                    ui,
                                    descriptions[index],
                                    description_height,
                                );
                            }
                            ui.colored_label(crate::ui_polish::ACCENT_TEXT(), *resolution);
                        })
                        .response
                        .interact(egui::Sense::click());
                    if response.clicked() {
                        chosen = Some(*preset);
                    }
                }
            });
            if let Some(preset) = chosen {
                self.basic_preset = preset;
                self.advanced_edited = false;
                self.apply_basic_selection();
            }
        });
    }

    fn basic_data_cards(&mut self, ui: &mut egui::Ui) {
        crate::ui_polish::card(ui, |ui| {
            ui.strong("Choose Data to Import");
            let cards = BASIC_DATA_CARDS;
            let imported: Vec<Option<crate::data_manager::SectionStatus>> = (0..5)
                .map(|index| {
                    self.basic_card_state(index).filter(|state| {
                        self.basic_cards[index]
                            || *state != crate::data_manager::SectionStatus::FailedImport
                    })
                })
                .collect();
            let columns = if ui.available_width() >= 1100.0 {
                5
            } else if ui.available_width() >= 640.0 {
                3
            } else {
                1
            };
            let mut toggled = None;
            // Rows of cards so narrow widths stack without a
            // horizontal scrollbar.
            for row_start in (0..5).step_by(columns) {
                let row_end = (row_start + columns).min(5);
                let row_descriptions: Vec<&str> = cards[row_start..row_end]
                    .iter()
                    .map(|(_, description)| *description)
                    .collect();
                let description_height = if columns == 1 {
                    0.0
                } else {
                    Self::basic_description_height(ui, &row_descriptions, columns)
                };
                ui.columns(columns, |cols| {
                    for (offset, col) in cols.iter_mut().enumerate() {
                        if row_start + offset >= row_end {
                            continue;
                        }
                        let index = row_start + offset;
                        let (label, description) = cards[index];
                        let selected = self.basic_cards[index];
                        let mut checkbox_toggled = false;
                        let response = egui::Frame::new()
                            .fill(crate::ui_polish::CARD_FILL())
                            .stroke(egui::Stroke::new(
                                if selected { 2_f32 } else { 1_f32 },
                                if selected {
                                    crate::ui_polish::ACCENT()
                                } else {
                                    crate::ui_polish::CARD_STROKE()
                                },
                            ))
                            .inner_margin(crate::ui_polish::SPACE_SM)
                            .corner_radius(crate::ui_polish::CARD_RADIUS)
                            .show(col, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal_wrapped(|ui| {
                                    // The checkbox owns its toggle
                                    // (keyboard included); the frame
                                    // click below is suppressed for
                                    // checkbox clicks so it toggles once.
                                    let mut checked = selected;
                                    if ui.checkbox(&mut checked, label).changed() {
                                        checkbox_toggled = true;
                                    }
                                    if let Some(state) = imported[index] {
                                        crate::ui_polish::badge(
                                            ui,
                                            state.label(),
                                            match state {
                                                crate::data_manager::SectionStatus::Imported => {
                                                    crate::ui_polish::GREEN()
                                                }
                                                crate::data_manager::SectionStatus::FailedImport => {
                                                    crate::ui_polish::RED()
                                                }
                                                _ => crate::ui_polish::GOLD(),
                                            },
                                        );
                                    }
                                });
                                if columns == 1 {
                                    ui.weak(description);
                                } else {
                                    Self::basic_description(
                                        ui,
                                        description,
                                        description_height,
                                    );
                                }
                            })
                            .response
                            .interact(egui::Sense::click());
                        if checkbox_toggled || response.clicked() {
                            toggled = Some(index);
                        }
                    }
                });
            }
            if let Some(index) = toggled {
                self.basic_cards[index] = !self.basic_cards[index];
                self.advanced_edited = false;
                self.apply_basic_selection();
            }
        });
    }

    /// Start from Basic: exact preset/cards, tools auto-download.
    /// A changed imported-data folder is saved as the Atlas root
    /// and Atlas restarts into Basic with the same choices,
    /// because every cache resolves under the root per process.
    fn basic_start(&mut self, ctx: &egui::Context) {
        self.basic_attempted_preset = Some(self.basic_preset);
        // Basic always imports exactly the displayed preset/cards.
        self.advanced_edited = false;
        self.basic_snapshot = None;
        self.apply_basic_selection();
        self.error = None;
        let chosen = Path::new(&self.data_folder);
        if !same_folder(chosen, &app_dir()) {
            match crate::storage::save_location(
                &crate::storage::pointer_path(),
                &default_app_dir(),
                chosen,
            ) {
                Ok(()) => {
                    // Preserve the choices into the new root, not
                    // only the old one: after restart every state
                    // lookup resolves under the chosen folder.
                    let new_root = crate::common::normalize_windows_path(
                        &chosen
                            .canonicalize()
                            .unwrap_or_else(|_| chosen.to_path_buf()),
                    );
                    let new_state = self.profile.state_at(&new_root);
                    self.save_selection_to(&new_state);
                    self.save_selection();
                    if normalize_game_for(self.profile, Path::new(&self.game)).is_ok() {
                        crate::persistence::save(&new_state.join("import-path.json"), &self.game);
                        crate::persistence::save(
                            &self.state_dir().join("import-path.json"),
                            &self.game,
                        );
                    }
                    self.restart_requested = true;
                }
                Err(error) => self.error = Some(error.into()),
            }
            return;
        }
        self.start(ctx);
    }

    /// Advanced Setup: one full-width column of cards in reading
    /// order. The page scrolls vertically; columns size from their
    /// contents so ordinary desktop rows do not wrap.
    fn full_dashboard(&mut self, ui: &mut egui::Ui, _ctx: &egui::Context) {
        let artifact_statuses = self.statuses();
        let statuses = crate::data_manager::section_statuses_cached(
            self.profile,
            &crate::storage::data_dir_for(self.profile),
        );
        self.map_group(ui, &statuses, &artifact_statuses);
        self.crafting_group(ui, &statuses);
        self.base_group(ui, &statuses);
        self.section_group(
            ui,
            "tools",
            "Tools",
            &crate::data_manager::TOOLS_KEYS,
            true,
            &statuses,
        );
        self.section_group(
            ui,
            "encyclopedia",
            "Encyclopedia",
            &crate::data_manager::ENCYCLOPEDIA_KEYS,
            true,
            &statuses,
        );
        self.section_group(
            ui,
            "events",
            "Events",
            &crate::data_manager::EVENTS_KEYS,
            true,
            &statuses,
        );
        self.unfinished_group(ui, &statuses, &artifact_statuses);
    }

    /// Map options card (Objects, Overlays, Textures), then the
    /// Terrain card with the Source, Terrain Grid, Terrain Mesh
    /// and Texture Mapping table.
    fn map_group(
        &mut self,
        ui: &mut egui::Ui,
        statuses: &std::collections::BTreeMap<String, crate::data_manager::SectionState>,
        artifact_statuses: &atlas_core::map_artifacts::Statuses,
    ) {
        let mut map_keys: Vec<&str> = crate::data_manager::MAP_OBJECTS_KEYS.to_vec();
        map_keys.extend(
            crate::data_manager::parts_for_keys(
                self.profile,
                &crate::data_manager::MAP_OVERLAYS_KEYS,
            )
            .into_iter()
            .map(|part| part.key.as_str()),
        );
        // Header status covers the Map card; time/size estimate
        // the current selection: selected Objects/Overlays
        // sections plus Texture Palette when selected. Terrain
        // artifacts are estimated in the Terrain header below,
        // never double-counted here.
        let map_artifacts: Vec<_> = if self.selection.palette {
            vec![atlas_core::map_artifacts::ArtifactRef::palette()]
        } else {
            Vec::new()
        };
        let info = self.combined_info(&map_keys, &map_artifacts, statuses, artifact_statuses);
        crate::ui_polish::card_compact(ui, |ui| {
            let (open, _) = self.group_header(ui, "map", "Map Features", true, &info, None);
            if !open {
                return;
            }
            // Map Objects: world, item data and sites composite.
            let objects_info = self.keys_info(&crate::data_manager::MAP_OBJECTS_KEYS, statuses);
            let object_parts = crate::data_manager::parts_for_keys(
                self.profile,
                &crate::data_manager::MAP_OBJECTS_KEYS,
            );
            let mut objects = object_parts
                .iter()
                .all(|part| self.setup_sections.contains(&part.key));
            let mut objects_changed = false;
            crate::data_manager::columns_row(
                ui,
                &objects_info,
                0.0,
                |ui, width| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width);
                            objects_changed = crate::ui_polish::checkbox_row_compact(
                                ui,
                                &mut objects,
                                "Map Objects",
                            )
                            .changed();
                        },
                    );
                },
                |_| {},
            );
            if objects_changed {
                if objects {
                    for part in &object_parts {
                        self.setup_sections.insert(part.key.clone());
                    }
                } else {
                    // Unchecking Objects unchecks dependents,
                    // overlays and every terrain artifact.
                    for key in crate::data_manager::MAP_OBJECTS_KEYS {
                        crate::data_manager::toggle_setup_section(
                            &mut self.setup_sections,
                            self.profile,
                            key,
                            false,
                        );
                    }
                    for part in crate::data_manager::parts_for_keys(
                        self.profile,
                        &crate::data_manager::MAP_OVERLAYS_KEYS,
                    ) {
                        self.setup_sections.remove(&part.key);
                    }
                    self.selection.grids.clear();
                    self.selection.meshes.clear();
                    self.selection.mappings.clear();
                    self.selection.mesh_depth.clear();
                }
                self.save_selection();
            }
            // Map Overlays: supported extras only, seeding the
            // world when checked. Precursor Arch Links and Brine
            // Pools are Unfinished, never overlays.
            let overlay_parts = crate::data_manager::parts_for_keys(
                self.profile,
                &crate::data_manager::MAP_OVERLAYS_KEYS,
            );
            if !overlay_parts.is_empty() {
                let overlay_keys: Vec<&str> =
                    overlay_parts.iter().map(|part| part.key.as_str()).collect();
                let overlays_info = self.keys_info(&overlay_keys, statuses);
                let mut overlays = overlay_keys
                    .iter()
                    .all(|key| self.setup_sections.contains(*key));
                let mut overlays_changed = false;
                crate::data_manager::columns_row(
                    ui,
                    &overlays_info,
                    0.0,
                    |ui, width| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(width);
                                overlays_changed = crate::ui_polish::checkbox_row_compact(
                                    ui,
                                    &mut overlays,
                                    "Map Overlays",
                                )
                                .changed();
                            },
                        );
                    },
                    |_| {},
                );
                if overlays_changed {
                    if overlays {
                        self.setup_sections.insert("world".into());
                        for key in &overlay_keys {
                            self.setup_sections.insert((*key).to_owned());
                        }
                    } else {
                        for key in &overlay_keys {
                            self.setup_sections.remove(*key);
                        }
                    }
                    self.save_selection();
                }
            }
            // Texture Palette: the shared palette. Unchecking it
            // unchecks every mapping; checking a mapping checks
            // it and the exact mesh.
            let textures_info = crate::map_imports::artifact_info(
                self.profile,
                &atlas_core::map_artifacts::ArtifactRef::palette(),
                Some(artifact_statuses),
                self.mesh_depth_resolution,
            );
            let mut textures = self.selection.palette;
            let mut textures_changed = false;
            crate::data_manager::columns_row(
                ui,
                &textures_info,
                0.0,
                |ui, width| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width);
                            textures_changed = crate::ui_polish::checkbox_row_compact(
                                ui,
                                &mut textures,
                                "Texture Palette",
                            )
                            .changed();
                        },
                    );
                },
                |_| {},
            );
            if textures_changed {
                crate::map_imports::apply_selection_change(
                    &mut self.selection,
                    &atlas_core::map_artifacts::ArtifactRef::palette(),
                    textures,
                );
                self.save_selection();
            }
        });
        // Terrain settings in their own card, below Map options.
        let terrain_artifacts: Vec<_> = self
            .selection
            .artifacts()
            .into_iter()
            .filter(|artifact| artifact.kind != atlas_core::map_artifacts::ArtifactKind::Palette)
            .collect();
        let terrain_info = self.combined_info(&[], &terrain_artifacts, statuses, artifact_statuses);
        crate::ui_polish::card_compact(ui, |ui| {
            let (open, _) =
                self.group_header(ui, "terrain", "Map Terrain", true, &terrain_info, None);
            if !open {
                return;
            }
            let (changed, added) = crate::map_imports::selection_table(
                ui,
                self.profile,
                Some(artifact_statuses),
                &mut self.selection,
                self.mesh_depth_resolution,
            );
            if added {
                // Grid and mesh auto-select Map Overlays and seed
                // Map Objects.
                self.seed_map_sections();
            }
            if changed {
                self.save_selection();
            }
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returning_to_basic_reapplies_displayed_preset_and_cards() {
        let mut setup = Setup::first_import_for(crate::game_profile::Game::Subnautica, None);
        setup.basic_preset = BasicPreset::Low;
        setup.basic_cards = [true, false, true, false, true];
        setup.apply_basic_selection();
        let displayed_sections = setup.setup_sections.clone();
        let displayed_selection = setup.selection.clone();
        // Advanced edits diverge from the displayed Basic choices.
        setup.basic_snapshot = Some((displayed_sections.clone(), displayed_selection.clone()));
        setup.setup_sections.clear();
        setup.selection.grids.clear();
        setup.advanced_edited = true;
        setup.basic_view = false;
        setup.return_to_basic();
        assert!(setup.basic_view);
        assert!(!setup.advanced_edited);
        assert!(setup.basic_snapshot.is_none());
        assert_eq!(setup.setup_sections, displayed_sections);
        assert_eq!(setup.selection, displayed_selection);
    }

    #[test]
    fn reset_defaults_clears_advanced_snapshot() {
        let mut setup = Setup::first_import_for(crate::game_profile::Game::Subnautica, None);
        setup.basic_snapshot = Some((setup.setup_sections.clone(), setup.selection.clone()));
        setup.advanced_edited = true;
        setup.reset_defaults();
        assert!(!setup.advanced_edited);
        assert!(setup.basic_snapshot.is_none());
        assert_eq!(setup.basic_preset, BasicPreset::Standard);
        assert_eq!(setup.basic_cards, [true; 5]);
    }

    #[test]
    fn same_folder_compares_canonically() {
        let root = std::env::temp_dir().join(format!("atlas-same-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("child")).unwrap();
        assert!(same_folder(&root, &root.join("child/..")));
        assert!(same_folder(
            &root,
            &PathBuf::from(format!("{}/", root.display()))
        ));
        assert!(!same_folder(&root, &root.join("child")));
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(&root, &link).unwrap();
            assert!(same_folder(&root, &link));
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn selection_saves_into_a_new_root_state_dir() {
        let setup = Setup::first_import_for(crate::game_profile::Game::Subnautica, None);
        let root = std::env::temp_dir().join(format!("atlas-new-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = setup.profile.state_at(&root);
        setup.save_selection_to(&state);
        let saved: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(state.join("setup-selection.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["basic_preset"], "standard");
        assert!(saved["sections"].as_array().is_some_and(|s| !s.is_empty()));
        let _ = std::fs::remove_dir_all(root);
    }

    fn shown(candidates: &[PathBuf]) -> Vec<String> {
        candidates
            .iter()
            .map(|path| path.display().to_string().replace('\\', "/"))
            .collect()
    }

    #[test]
    fn windows_candidates_are_steam_then_epic_then_discord() {
        let candidates = standard_install_candidates(
            crate::game_profile::Game::BelowZero,
            DiscoveryPlatform::Windows,
            DiscoveryEnv {
                user_profile: Some(Path::new(r"C:\Users\maddy")),
                local_app_data: Some(Path::new(r"C:\Users\maddy\AppData\Local")),
                program_files: Some(Path::new(r"C:\Program Files")),
                program_files_x86: Some(Path::new(r"C:\Program Files (x86)")),
                ..DiscoveryEnv::default()
            },
            &[PathBuf::from(r"D:\SteamLibrary")],
        );
        let shown = shown(&candidates);
        // Exact order: Steam defaults, registered Steam library,
        // Epic, Discord. No Desktop or other user folder anywhere.
        assert_eq!(
            shown,
            [
                "C:/Program Files (x86)/Steam/steamapps/common/SubnauticaZero",
                "C:/Program Files (x86)/Steam/steamapps/common/Subnautica Expansion",
                "C:/Program Files/Steam/steamapps/common/SubnauticaZero",
                "C:/Program Files/Steam/steamapps/common/Subnautica Expansion",
                "D:/SteamLibrary/steamapps/common/SubnauticaZero",
                "D:/SteamLibrary/steamapps/common/Subnautica Expansion",
                "C:/Program Files/Epic Games/SubnauticaBelowZero",
                "C:/Program Files/Epic Games/Subnautica Below Zero",
                "C:/Program Files/Epic Games/SubnauticaZero",
                "C:/Program Files (x86)/Epic Games/SubnauticaBelowZero",
                "C:/Program Files (x86)/Epic Games/Subnautica Below Zero",
                "C:/Program Files (x86)/Epic Games/SubnauticaZero",
                "C:/Users/maddy/AppData/Local/DiscordGames/Subnautica Below Zero",
                "C:/Users/maddy/AppData/Local/DiscordGames/SubnauticaBelowZero",
                "C:/Users/maddy/AppData/Local/DiscordGames/SubnauticaZero",
            ]
        );
        assert!(!shown.iter().any(|path| path.contains("Desktop")));
        let libraries = steam_library_paths(
            "\"path\"\t\t\"D:\\\\SteamLibrary\"\n\"label\"\t\t\"x\"\n\"1\"\t\t\"E:\\\\SteamLibrary\"\n\"2\"\t\t\"F:\\\\Games\"",
        );
        assert_eq!(
            libraries,
            vec![
                PathBuf::from(r"D:\SteamLibrary"),
                PathBuf::from(r"E:\SteamLibrary")
            ]
        );
    }

    #[test]
    fn macos_and_linux_candidates_use_launcher_defaults_only() {
        let home = Path::new("/Users/maddy");
        let mac = shown(&standard_install_candidates(
            crate::game_profile::Game::Subnautica,
            DiscoveryPlatform::MacOs,
            DiscoveryEnv {
                home: Some(home),
                ..DiscoveryEnv::default()
            },
            &[],
        ));
        assert_eq!(
            mac,
            [
                "/Users/maddy/Library/Application Support/Steam/steamapps/common/Subnautica",
                "/Users/Shared/Epic Games/Subnautica",
                "/Users/maddy/Library/Application Support/Epic Games/Subnautica",
                "/Users/maddy/Games/Heroic/Subnautica",
                "/Applications/DiscordGames/Subnautica",
            ]
        );
        let linux_home = Path::new("/home/maddy");
        let linux = shown(&standard_install_candidates(
            crate::game_profile::Game::BelowZero,
            DiscoveryPlatform::Linux,
            DiscoveryEnv {
                home: Some(linux_home),
                xdg_data_home: Some(Path::new("/home/maddy/.local/share")),
                ..DiscoveryEnv::default()
            },
            &[],
        ));
        // Steam defaults (XDG duplicate deduplicated), then Epic
        // via Heroic defaults; Discord had no Linux store default.
        assert_eq!(
            linux,
            [
                "/home/maddy/.local/share/Steam/steamapps/common/SubnauticaZero",
                "/home/maddy/.local/share/Steam/steamapps/common/Subnautica Expansion",
                "/home/maddy/.steam/steam/steamapps/common/SubnauticaZero",
                "/home/maddy/.steam/steam/steamapps/common/Subnautica Expansion",
                "/home/maddy/.steam/root/steamapps/common/SubnauticaZero",
                "/home/maddy/.steam/root/steamapps/common/Subnautica Expansion",
                "/home/maddy/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/SubnauticaZero",
                "/home/maddy/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Subnautica Expansion",
                "/home/maddy/snap/steam/common/.local/share/Steam/steamapps/common/SubnauticaZero",
                "/home/maddy/snap/steam/common/.local/share/Steam/steamapps/common/Subnautica Expansion",
                "/home/maddy/Games/Heroic/SubnauticaBelowZero",
                "/home/maddy/Games/Heroic/Subnautica Below Zero",
                "/home/maddy/Games/Heroic/SubnauticaZero",
                "/home/maddy/.var/app/com.heroicgameslauncher.hgl/Games/Heroic/SubnauticaBelowZero",
                "/home/maddy/.var/app/com.heroicgameslauncher.hgl/Games/Heroic/Subnautica Below Zero",
                "/home/maddy/.var/app/com.heroicgameslauncher.hgl/Games/Heroic/SubnauticaZero",
            ]
        );
        assert!(!linux.iter().any(|path| path.contains("Desktop")));
    }

    #[test]
    fn discovery_picks_first_valid_install_and_skips_decoys() {
        // Fake Windows layout under a temp root: a wrong-game decoy
        // in Steam, valid Below Zero in Epic and Discord. Epic wins.
        let root = std::env::temp_dir().join(format!("atlas-discovery-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let make_install = |folder: &Path, world: &str| {
            let data = folder.join("SubnauticaZero_Data");
            std::fs::create_dir_all(data.join("Managed")).unwrap();
            std::fs::create_dir_all(data.join("StreamingAssets/SNUnmanagedData").join(world))
                .unwrap();
            std::fs::write(data.join("Managed/Assembly-CSharp.dll"), []).unwrap();
            std::fs::write(data.join("StreamingAssets/SNUnmanagedData/prefabs.db"), []).unwrap();
            std::fs::write(
                data.join("StreamingAssets/SNUnmanagedData")
                    .join(world)
                    .join("biomeMap.bin"),
                [],
            )
            .unwrap();
        };
        let program_files = root.join("Program Files");
        let local = root.join("Local");
        make_install(
            &program_files.join("Steam/steamapps/common/SubnauticaZero"),
            "Build18",
        );
        make_install(
            &program_files.join("Epic Games/SubnauticaBelowZero"),
            "Expansion",
        );
        make_install(
            &local.join("DiscordGames/Subnautica Below Zero"),
            "Expansion",
        );
        let candidates = standard_install_candidates(
            crate::game_profile::Game::BelowZero,
            DiscoveryPlatform::Windows,
            DiscoveryEnv {
                local_app_data: Some(&local),
                program_files: Some(&program_files),
                ..DiscoveryEnv::default()
            },
            &[],
        );
        let picked = candidates
            .iter()
            .find(|candidate| {
                normalize_game_for(crate::game_profile::Game::BelowZero, candidate).is_ok()
            })
            .unwrap();
        assert_eq!(
            picked,
            &program_files.join("Epic Games/SubnauticaBelowZero")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn basic_card_descriptions_are_exact_and_rows_reserve_tallest() {
        assert_eq!(
            basic_map_description(BasicPreset::Low, false),
            "Fastest import and smallest storage size. Uses the scanner mesh at 1024×1024 resolution, without terrain textures."
        );
        assert_eq!(
            basic_map_description(BasicPreset::Low, true),
            "Fastest import and smallest storage size. Uses the full world terrain at 1024×1024 resolution with terrain textures."
        );
        assert_eq!(
            basic_map_description(BasicPreset::Standard, false),
            "Recommended balance of detail, import time and storage. Uses the full world terrain at 4096×4096 resolution with terrain textures."
        );
        assert_eq!(
            basic_map_description(BasicPreset::High, true),
            "Sharpest terrain mesh for extra details. Full terrain with 0.25 m per pixel and terrain textures, but the largest and slowest import."
        );
        assert_eq!(
            BASIC_DATA_CARDS,
            [
                (
                    "Crafting",
                    "Recipes, ingredients, crafting trees, and material totals for planning what resources to gather and which items to craft."
                ),
                (
                    "Base Planning",
                    "Complete base planning with game-accurate models and placement, providing resource cost, energy usage, and structural integrity data."
                ),
                (
                    "Tools",
                    "Tools for tracking blueprints, energy and fuel rules, commands, food, gardening, and resource renewal, as well as detailed base location comparisons."
                ),
                (
                    "Encyclopedia",
                    "Complete database of PDA entries, images, creature, and item statistics, as well as acquisition details and game reference data."
                ),
                (
                    "Events",
                    "Full list of story triggers, radio messages, goals, and progression events, including their requirements."
                ),
            ]
        );

        let ctx = egui::Context::default();
        let mut heights = Vec::new();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let descriptions: Vec<&str> = BASIC_DATA_CARDS[..3]
                        .iter()
                        .map(|(_, description)| *description)
                        .collect();
                    heights.push(Setup::basic_description_height(ui, &descriptions, 3));
                    for description in descriptions {
                        heights.push(Setup::basic_description_height(ui, &[description], 3));
                    }
                });
            },
        );
        assert_eq!(heights.len(), 4);
        assert!(heights[1..].iter().all(|height| heights[0] >= *height));
        assert!(heights[0] > heights[1]);
    }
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
        // Fresh-install state/cache files and v2 folders are not
        // legacy flat data, so no Reimport Required badge.
        for name in [
            "game-icon.png",
            "import-failures.json",
            "setup-selection.json",
            "appearance.json",
        ] {
            std::fs::write(root.join(name), "{}").unwrap();
        }
        std::fs::create_dir_all(root.join("sections/recipes")).unwrap();
        std::fs::write(root.join("sections/recipes/section.json"), "{}").unwrap();
        std::fs::create_dir_all(root.join("map-artifacts")).unwrap();
        std::fs::write(root.join("map-artifacts/x.bin"), b"x").unwrap();
        assert_eq!(dataset_readiness(&root, game), DatasetReadiness::Missing);
        std::fs::write(root.join("manifest.json"), "{corrupt").unwrap();
        assert!(matches!(
            dataset_readiness(&root, game),
            DatasetReadiness::Repair(_)
        ));
        // Legacy format opens Basic Setup for reimport.
        std::fs::write(root.join("manifest.json"), r#"{"game_id":"subnautica"}"#).unwrap();
        assert_eq!(dataset_readiness(&root, game), DatasetReadiness::Legacy);
        std::fs::write(
            root.join("manifest.json"),
            r#"{"format_version":3,"game_id":"subnautica"}"#,
        )
        .unwrap();
        assert!(matches!(
            dataset_readiness(&root, game),
            DatasetReadiness::Future(_)
        ));
        std::fs::write(
            root.join("manifest.json"),
            r#"{"format_version":2,"game_id":"below-zero"}"#,
        )
        .unwrap();
        assert!(matches!(
            dataset_readiness(&root, game),
            DatasetReadiness::Repair(_)
        ));
        std::fs::write(
            root.join("manifest.json"),
            r#"{"format_version":2,"game_id":"subnautica"}"#,
        )
        .unwrap();
        // Ready also needs the world metadata the map opens with.
        assert_eq!(dataset_readiness(&root, game), DatasetReadiness::Missing);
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
            (ImportMode::Section("terrain".into()), false, false),
            (ImportMode::Section("mesh3d".into()), false, false),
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
            setup.auto_start = false;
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
            // Parity: both are exactly the registry sections.
            assert_eq!(import_data, setup);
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
            assert!(!defaults.contains("alien-arch-links"));
            assert!(!defaults.contains("brine-pools"));
            if game == crate::game_profile::Game::BelowZero {
                assert!(!setup.contains("aurora-models"));
                assert!(!setup.contains("lifepod"));
            }
        }
        // Registry requires only: icons pull recipes, food
        // rules pull nothing.
        let game = crate::game_profile::Game::Subnautica;
        let mut selected = std::collections::BTreeSet::new();
        crate::data_manager::toggle_setup_section(&mut selected, game, "icons", true);
        assert!(selected.contains("recipes"));
        crate::data_manager::toggle_setup_section(&mut selected, game, "food-rules", true);
        assert!(!selected.contains("encyclopedia-statistics"));
        // Checkbox selections expand to exact parts.
        let expanded = crate::data_manager::expand_setup_sections(
            game,
            ["encyclopedia".into(), "crafting".into(), "events".into()],
        );
        assert_eq!(expanded.len(), 9);
        assert!(expanded.contains("encyclopedia-statistics"));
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
        let render_positions = |setup: &mut Setup| {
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
                    egui::Shape::Text(text) => {
                        Some((text.galley.text().to_owned(), text.pos, text.galley.size()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut setup = Setup::first_import(None);
        // Basic Setup is the default first screen.
        let basic_positions = render_positions(&mut setup);
        let advanced_button = basic_positions
            .iter()
            .find(|(label, _, _)| label == "Advanced Setup")
            .expect("Advanced Setup button");
        assert!(
            advanced_button.1.x > 1200. && advanced_button.1.y < 80.,
            "Advanced Setup must be top-right: {advanced_button:?}"
        );
        let basic_labels = render(&mut setup);
        for label in [
            "Advanced Setup",
            "Game Installation",
            "Imported Data Folder",
            "Choose Map Detail",
            "Low",
            "Standard",
            "High",
            basic_map_description(BasicPreset::Low, false),
            basic_map_description(BasicPreset::Standard, false),
            basic_map_description(BasicPreset::High, false),
            "4 m / pixel",
            "1 m / pixel",
            "¼ m / pixel",
            "Choose Data to Import",
            "Crafting",
            "Base Planning",
            "Tools",
            "Encyclopedia",
            "Events",
            BASIC_DATA_CARDS[0].1,
            BASIC_DATA_CARDS[1].1,
            BASIC_DATA_CARDS[2].1,
            BASIC_DATA_CARDS[3].1,
            BASIC_DATA_CARDS[4].1,
        ] {
            assert!(
                basic_labels.iter().any(|shown| shown == label),
                "Basic {label}: {basic_labels:?}"
            );
        }
        assert!(!basic_labels.iter().any(|shown| shown == "Ultra"));
        for removed in [
            "Uses scanner mesh",
            "Uses the world mesh",
            "No Terrain Textures",
            "Includes Terrain Textures",
            "Recipes and materials",
            "Structures and pieces",
            "Equipment and upgrades",
            "Entries and reference data",
            "Triggers and event data",
        ] {
            assert!(
                !basic_labels.iter().any(|shown| shown == removed),
                "removed Basic subtitle still shown: {removed}"
            );
        }
        assert!(!basic_labels.iter().any(|shown| shown == "Unfinished"));
        // Equal reserved description height keeps each row aligned:
        // map resolution lines share a y, as do the five data-card
        // descriptions in their single wide row.
        let y_of = |label: &str| {
            basic_positions
                .iter()
                .find(|(shown, _, _)| shown == label)
                .unwrap_or_else(|| panic!("Basic label missing: {label}"))
                .1
                .y
        };
        let resolution_y = y_of("4 m / pixel");
        for label in ["1 m / pixel", "¼ m / pixel"] {
            assert!(
                (y_of(label) - resolution_y).abs() <= 1.0,
                "map resolution alignment: {label}"
            );
        }
        let description_y = y_of(BASIC_DATA_CARDS[0].1);
        for (_, description) in &BASIC_DATA_CARDS[1..] {
            assert!(
                (y_of(description) - description_y).abs() <= 1.0,
                "data description alignment: {description}"
            );
        }
        setup.basic_view = false;
        // Seed defaults explicitly: first_import restores the
        // saved selection, and ambient state must not decide this.
        setup.setup_sections = crate::data_manager::default_setup_sections(setup.profile);
        assert_eq!(
            setup.setup_sections,
            crate::data_manager::default_setup_sections(setup.profile)
        );
        let positions = render_positions(&mut setup);
        let basic_button = positions
            .iter()
            .find(|(label, _, _)| label == "Basic Setup")
            .unwrap_or_else(|| {
                panic!(
                    "Basic Setup button missing: {:?}",
                    positions
                        .iter()
                        .filter(|(_, pos, _)| pos.y < 160.)
                        .collect::<Vec<_>>()
                )
            });
        let title = positions
            .iter()
            .find(|(label, _, _)| label == "Set Up Atlas")
            .expect("Advanced Setup title");
        assert!(
            basic_button.1.x > 1200. && basic_button.1.y < 80.,
            "Basic Setup must be top-right: {basic_button:?}"
        );
        assert!(
            title.1.x < 100. && (title.1.y - basic_button.1.y).abs() < 20.,
            "Advanced title and Basic Setup must share the header row: title {title:?}, button {basic_button:?}"
        );
        let labels = render(&mut setup);
        // Map expanded across the top; Tools, Encyclopedia and
        // Events expanded below; Crafting, Base Planning and
        // Unfinished collapsed, so their component rows hide.
        for label in [
            "Map Features",
            "Map Objects",
            "Map Overlays",
            "Texture Palette",
            "Source",
            "Terrain Grid",
            "Terrain Mesh",
            "Texture Mapping",
            "Disabled",
            "Map Terrain",
            "Crafting",
            "Base Planning",
            "Tools",
            "Blueprints",
            "Scanner",
            "Temperature",
            "Fuel and Power",
            "Commands",
            "Food/Water",
            "Garden",
            "Resource Renewal",
            "Encyclopedia",
            "Entries",
            "Images",
            "Statistics",
            "Acquisition",
            "Object Reference",
            "Events",
            "Event Entries",
            "Event Audio",
            "Unfinished",
        ] {
            assert!(labels.iter().any(|shown| shown == label), "{label}");
        }
        for label in [
            "Status",
            "Time",
            "Size",
            "Recipes",
            "Item Icons",
            "Builder Catalogue",
            "Placement Rules",
            "Precursor Arch Links",
            "Brine Pools",
        ] {
            assert!(!labels.iter().any(|shown| shown == label), "{label} shown");
        }
    }

    #[test]
    fn basic_presets_are_exact_and_never_unfinished() {
        for (game, preset, grid, mesh, palette, mapping) in [
            (
                crate::game_profile::Game::Subnautica,
                BasicPreset::Low,
                "mini2-4m",
                "mini2-4m",
                false,
                None,
            ),
            (
                crate::game_profile::Game::Subnautica,
                BasicPreset::Standard,
                "full-1m",
                "full-1m",
                true,
                Some("full-1m"),
            ),
            (
                crate::game_profile::Game::Subnautica,
                BasicPreset::High,
                "full-1m",
                "full-quarter",
                true,
                Some("full-quarter"),
            ),
            (
                crate::game_profile::Game::BelowZero,
                BasicPreset::Low,
                "full-4m",
                "full-4m",
                true,
                Some("full-4m"),
            ),
            (
                crate::game_profile::Game::BelowZero,
                BasicPreset::High,
                "full-1m",
                "full-quarter",
                true,
                Some("full-quarter"),
            ),
        ] {
            let mut setup = Setup::first_import_for(game, None);
            setup.basic_preset = preset;
            setup.basic_cards = [true; 5];
            setup.apply_basic_selection();
            assert_eq!(
                setup.selection.grids,
                [grid.to_owned()].into_iter().collect()
            );
            assert_eq!(
                setup.selection.meshes,
                [mesh.to_owned()].into_iter().collect()
            );
            assert_eq!(setup.selection.palette, palette);
            assert_eq!(
                setup.selection.mappings,
                mapping
                    .map(|id| [id.to_owned()].into_iter().collect())
                    .unwrap_or_default()
            );
            assert!(setup.selection.mesh_depth.is_empty());
            assert!(setup.download);
            for key in [
                "world",
                "item-data",
                "sites",
                "recipes",
                "builder-catalogue",
                "blueprint-rules",
                "encyclopedia-entries",
                "event-entries",
                "audio",
            ] {
                assert!(setup.setup_sections.contains(key), "{key}");
            }
            for key in crate::data_manager::UNFINISHED_KEYS {
                assert!(
                    !setup.setup_sections.contains(key),
                    "{key} unfinished in Basic"
                );
            }
            if game == crate::game_profile::Game::Subnautica {
                for key in crate::data_manager::MAP_OVERLAYS_KEYS {
                    assert!(setup.setup_sections.contains(key), "{key} overlay");
                }
                for key in ["save-floorplans", "pda-signal-icons"] {
                    assert!(setup.setup_sections.contains(key), "{key} save map");
                }
            } else {
                for key in ["save-floorplans", "pda-signal-icons"] {
                    assert!(!setup.setup_sections.contains(key), "{key} Subnautica only");
                }
            }
        }
        // Cards off removes their data; map objects/overlays stay.
        let mut setup = Setup::first_import(None);
        setup.basic_cards = [false; 5];
        setup.apply_basic_selection();
        assert!(setup.setup_sections.contains("world"));
        assert!(setup.setup_sections.contains("builder-catalogue"));
        assert!(setup.setup_sections.contains("save-floorplans"));
        assert!(setup.setup_sections.contains("pda-signal-icons"));
        assert!(!setup.setup_sections.contains("recipes"));
        assert!(!setup.setup_sections.contains("event-entries"));
        assert!(!setup.setup_sections.contains("audio"));
    }

    #[test]
    fn basic_setup_imports_events_by_default() {
        // Fresh Basic cards are all on, Events included, at every
        // preset and for both games; the registry defaults agree.
        for game in [
            crate::game_profile::Game::Subnautica,
            crate::game_profile::Game::BelowZero,
        ] {
            let defaults = crate::data_manager::default_setup_sections(game);
            for key in crate::data_manager::EVENTS_KEYS {
                assert!(defaults.contains(key), "{key} default");
                assert!(crate::data_manager::setup_part_default(key), "{key}");
            }
            for preset in [BasicPreset::Low, BasicPreset::Standard, BasicPreset::High] {
                let mut setup = Setup::first_import_for(game, None);
                setup.basic_preset = preset;
                setup.basic_cards = [true; 5];
                setup.apply_basic_selection();
                for key in crate::data_manager::EVENTS_KEYS {
                    assert!(
                        setup.setup_sections.contains(key),
                        "{key} in Basic {preset:?}"
                    );
                }
            }
        }
        assert_eq!(BASIC_DATA_CARDS[4].0, "Events");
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
        setup.basic_view = false;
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
            labels.iter().any(|label| label == "Unfinished"),
            "{labels:?}"
        );
        // Collapsed Unfinished hides the Mesh Depth row.
        assert!(!labels.iter().any(|label| label == "Mesh Depth"));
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
        explicit.auto_start = false;
        explicit.selection.mesh_depth.clear();
        explicit.mesh_depth_resolution = 4096;
        assert!(explicit.mesh_depth_snapshot().is_some());
        assert!(explicit.label().contains("Mesh Depth"));
        let labels = render(&mut explicit);
        assert!(labels.iter().any(|label| label == "Generate"));
        assert!(labels.iter().any(|label| label == "Choose Folder…"));
        let (bytes, seconds, _) = explicit.estimate();
        let (sidecar_bytes, sidecar_seconds) = crate::estimates::mesh_depth(4096);
        assert!(bytes >= sidecar_bytes && seconds >= sidecar_seconds);
    }
    #[test]
    fn all_reimport_preserves_present_mesh_depth_resolution() {
        let mut setup = Setup::section_import("all".into());
        setup.mesh_depth_feature = true;
        setup.selection.mesh_depth.clear();
        setup.mesh_depth_resolution = 8192;
        let status = |artifact, present, resolution| atlas_core::map_artifacts::Status {
            artifact,
            ready: present,
            usable: present,
            present,
            bytes: 0,
            failed: false,
            failure_key: String::new(),
            detail: None,
            mesh_depth_resolution: resolution,
        };
        let statuses = atlas_core::map_artifacts::Statuses {
            grids: Vec::new(),
            meshes: Vec::new(),
            palette: status(
                atlas_core::map_artifacts::ArtifactRef::palette(),
                false,
                None,
            ),
            mappings: Vec::new(),
            mesh_depth: vec![status(
                atlas_core::map_artifacts::ArtifactRef::mesh_depth("full-1m", "full-1m"),
                true,
                Some(4096),
            )],
        };
        let snapshot = setup.mesh_depth_snapshot_from(Some(&statuses)).unwrap();
        assert_eq!(snapshot.resolution, 4096);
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
        // Entering the page must not start the deletion silently;
        // the single confirmation dialog is already open.
        assert!(!setup.running);
        assert!(setup.confirm_delete);
        let labels: Vec<_> = output
            .unwrap()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(labels.iter().any(|label| label == "Delete Map Data?"));
        assert!(labels.iter().any(|label| label == "Delete Map Data"));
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
        // The import starts immediately on entry: the invalid
        // game path fails validation and opens Setup with the
        // error, no confirmation or plan list intervening, and
        // dependent regeneration has been forced on.
        let _ = render(&mut setup, vec![]);
        // Bottom panel resizes to the bounded banner on the next frame.
        let output = render(&mut setup, vec![]);
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(setup.error.is_some());
        assert!(!setup.running);
        assert!(setup.show_options);
        assert!(labels.iter().any(|label| label == "Reimport"));
        assert!(!labels.iter().any(|label| {
            label == "Confirm Import"
                || label == "Regenerate Dependents"
                || label.starts_with("Import: ")
                || label.starts_with("Reimport: ")
        }));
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
        setup.basic_view = false;
        // Seed the fresh-install selection explicitly: Setup::first_import
        // reads the saved selection from the real state folder, and
        // ambient state on the test machine must not decide this.
        setup.selection = atlas_core::map_artifacts::Selection {
            grids: ["mini2-2m".into()].into_iter().collect(),
            meshes: ["mini2-2m".into()].into_iter().collect(),
            palette: false,
            mappings: Default::default(),
            mesh_depth: Default::default(),
        };
        setup.setup_sections.clear();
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
        assert!(labels.iter().any(|(s, _)| s == "Map Features"));
        assert!(labels.iter().any(|(s, _)| s == "Map Objects"));
        assert!(labels.iter().any(|(s, _)| s == "Map Overlays"));
        assert!(labels.iter().any(|(s, _)| s == "Texture Palette"));
        assert!(labels.iter().any(|(s, _)| s == "Disabled"));
        assert!(labels.iter().any(|(s, _)| s == "Terrain Grid"));
        assert!(labels.iter().any(|(s, _)| s == "Terrain Mesh"));
        assert!(labels.iter().any(|(s, _)| s == "Texture Mapping"));
        // Detail labels repeat across sources and columns.
        // "4 m" occurrences in reading order: Scanner Terrain grid, Scanner Terrain
        // mesh, Full grid, Full mesh, Full mapping (Scanner Terrain
        // mapping is Disabled, with no detail label).
        let click = |setup: &mut Setup, label: &str, occurrence: usize| {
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
            let pos = positions.into_iter().nth(occurrence).unwrap();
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
        assert!(!setup.selection.meshes.contains("full-4m"));
        // Full Terrain 4 m mapping: requires Texture Palette and
        // the exact mesh, and seeds Map Objects and Overlays.
        click(&mut setup, "4 m", 4);
        assert!(setup.selection.meshes.contains("full-4m"));
        assert!(setup.selection.mappings.contains("full-4m"));
        assert!(setup.selection.palette);
        for key in [
            "world",
            "item-data",
            "sites",
            "lifepod",
            "aurora-shape",
            "aurora-hazards",
        ] {
            assert!(setup.setup_sections.contains(key), "{key} not seeded");
        }
        // Unchecking the exact mesh unchecks its mapping.
        click(&mut setup, "4 m", 3);
        assert!(!setup.selection.meshes.contains("full-4m"));
        assert!(!setup.selection.mappings.contains("full-4m"));
        assert!(setup.selection.meshes.contains("mini2-2m"));
    }
    #[test]
    fn profile_requests_preserve_core_reload_boundary() {
        let request = crate::map_imports::Request::new(
            "reimport",
            vec![atlas_core::map_artifacts::ArtifactRef::mapping(
                "full-quarter",
            )],
        );
        let setup = Setup::profile_import(request);
        assert!(!setup.changes_map());
        assert_eq!(setup.changed_profile().as_deref(), Some("full-quarter"));
        let request = crate::map_imports::Request::new(
            "generate",
            vec![atlas_core::map_artifacts::ArtifactRef::mesh_depth(
                "full-quarter",
                "full-1m",
            )],
        );
        let setup = Setup::profile_import(request);
        assert_eq!(setup.changed_profile().as_deref(), Some("all"));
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
        assert_eq!(
            setup.error.as_ref().map(|e| e.message.as_str()),
            Some("Missing game files")
        );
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
            crate::common::normalize_windows_path(&checkout.canonicalize().unwrap())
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
            crate::common::normalize_windows_path(&resources.canonicalize().unwrap())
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
            crate::common::normalize_windows_path(&checkout.canonicalize().unwrap())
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
            crate::common::normalize_windows_path(&checkout.canonicalize().unwrap())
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
        let python = tools.join("python-env/bin/python");
        for file in [
            &assetstudio,
            &terrain_probe,
            &schema_probe,
            &dotnet,
            &python,
        ] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "tool").unwrap();
        }
        std::fs::set_permissions(&dotnet, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(tools.join("python-env/pyvenv.cfg"), "home = /outside\n").unwrap();
        std::fs::create_dir_all(&rasterizers).unwrap();
        let values = serde_json::json!({
            "terrain_probe": terrain_probe,
            "assetstudio": assetstudio,
            "dotnet": dotnet,
            "python": python,
            "rasterizers": rasterizers,
            "schema_probe": schema_probe,
            "platform": "osx-arm64",
            "dotnet_architecture": "arm64",
            "dotnet_rid": "osx-arm64",
        });
        let config = tools.join("tool-config.json");
        std::fs::write(&config, values.to_string()).unwrap();
        let mut ready = values.clone();
        ready["event"] = "ready".into();
        ready["config_path"] = serde_json::json!(config);
        assert!(validate_bootstrap_ready(&ready, &home, &root, python.to_str().unwrap()).is_ok());

        // The ready event cannot name different tools from the
        // config handed to the importer.
        let other_dotnet = base.join("system/other-dotnet");
        std::fs::write(&other_dotnet, "tool").unwrap();
        std::fs::set_permissions(&other_dotnet, std::fs::Permissions::from_mode(0o755)).unwrap();
        ready["dotnet"] = serde_json::json!(other_dotnet);
        assert!(validate_bootstrap_ready(&ready, &home, &root, python.to_str().unwrap()).is_err());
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

pub fn local_python() -> Result<String, String> {
    crate::python_setup::resolve_existing(&resources(), &app_dir().join("tools"))
        .map(|selected| selected.executable.to_string_lossy().into_owned())
        .map_err(|error| {
            format!(
                "Atlas Python setup is required before this action. Start an import or tool setup, then try again. {error}"
            )
        })
}

/// Friendly label for an extraction script in the step list.
fn step_label(name: &str) -> String {
    let label = match name {
        "mesh-depth" => "Mesh Depth",
        "finalise" => "Finalising and Publishing Data",
        "extract_world.py" => "Objects and Biomes",
        "extract_cave_batches.py" => "Caves",
        "prepare_overlay_sites.py" | "extract_overlay_sites.py" => "Map Sites",
        "prepare_ion_cubes.py" | "augment_ion_cubes.py" => "Ion Cubes",
        "prepare_placeholder_census.py" | "augment_placeholder_objects.py" => "Nested Objects",
        "augment_object_catalog.py" | "build_catalog.py" => "Object Catalogue",
        "prepare_object_capabilities.py" | "extract_object_capabilities.py" => "Object Properties",
        "extract_tech_info.py" => "Technology Data",
        "build_entity_identifiers.py" => "Object Names",
        "extract_full_terrain.py" => "Full Terrain",
        "build_small_caves.py" => "Small Caves",
        "extract_world_features.py" => "World Features",
        "extract_startmask.py" => "Lifepod Spawn Area",
        "extract_aurora_shape.py" => "Aurora Shape",
        "extract_aurora_hazards.py" => "Aurora Hazards",
        "extract_routes_placement.py" => "Routes and Placement",
        "extract_planning.py" => "Tools",
        "extract_commands.py" => "Commands",
        "extract_fragment_models.py" => "Fragment Models and Textures",
        "extract_base_planner.py" => "Builder Catalogue",
        "extract_aurora_models.py" => "Aurora Models and Textures",
        "extract_structure_models.py" => "Structure Models",
        "extract_terrain_colours.py" => "Texture Palette",
        "extract_encyclopedia.py" => "Entries",
        "extract_recipes.py" => "Recipes",
        "extract_crafting_icons.py" => "Item Icons",
        "extract_events.py" => "Event Entries",
        "extract_event_audio.py" => "Event Audio",
        "extract_encyclopedia_prefabs.py" => "Statistics",
        "extract_encyclopedia_details.py" => "Encyclopedia Details",
        "extract_field_guide.py" => "Food/Water, Garden and Resource Renewal",
        other => {
            // Unknown step names are plain-ified, never shown
            // raw: no script filename, node id or section key.
            let plain = other
                .trim_end_matches(".py")
                .split(['_', '-', ':'])
                .filter(|word| {
                    !word.is_empty()
                        && !matches!(
                            *word,
                            "extract"
                                | "prepare"
                                | "build"
                                | "sample"
                                | "assemble"
                                | "augment"
                                | "decode"
                                | "section"
                                | "artifact"
                                | "intermediate"
                        )
                })
                .map(|word| {
                    let mut chars = word.chars();
                    match chars.next() {
                        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                        None => String::new(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            return if plain.is_empty() {
                "Import Data".to_owned()
            } else {
                plain
            };
        }
    };
    label.to_owned()
}

/// Conservative planning baselines for optional import families (not measured sizes).
#[cfg(test)]
mod progress_tests {
    use super::*;

    #[test]
    fn footer_eta_uses_forecast_and_job_clock_does_not_reset() {
        let mut setup = Setup::first_import(None);
        setup.running = true;
        setup.progress = 0.14;
        setup.scripts = Some(serde_json::json!({
            "script_progress": 0.14,
            "remaining_seconds": 360,
            "steps": []
        }));
        let started = std::time::Instant::now() - std::time::Duration::from_secs(61);
        setup.started = Some(started);
        assert!(setup.footer().3.contains("6m 0s"));
        setup.sender.send(Message::ProgressUnknown).unwrap();
        setup.poll();
        assert_eq!(setup.started, Some(started));
        assert_eq!(setup.progress, 0.14);
    }

    #[test]
    fn import_view_groups_steps_and_log_fills_panel() {
        let mut setup = Setup::first_import(None);
        setup.basic_view = false;
        setup.running = true;
        setup.progress = f32::NAN;
        setup.scripts = Some(serde_json::json!({
            "script_progress": 0.42,
            "remaining_seconds": 300,
            "steps": [
                {"name": "extract_world.py", "state": "done", "fraction": 1.0},
                {"name": "extract_encyclopedia.py", "state": "active", "fraction": 0.5, "detail": "1 / 2"},
                {"name": "extract_recipes.py", "state": "active", "fraction": null, "detail": null},
                {"name": "extract_events.py", "state": "pending", "fraction": null, "detail": null}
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
        let encyclopedia = find("Entries").1;
        let recipes = find("Recipes").1;
        let operation = find("Current Operation").1;
        let log = find("Import Log").1;
        assert!(overall.y < encyclopedia.y && encyclopedia.y < recipes.y);
        assert!(recipes.y < operation.y && operation.y < log.y);
        assert!(texts.iter().any(|(t, _, _)| t == "50%, 1 / 2"), "{texts:?}");
        assert!(texts.iter().any(|(t, _, _)| t == "Running"), "{texts:?}");
        assert!(!texts.iter().any(|(t, _, _)| t == "5%"), "{texts:?}");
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
        // over "Preparing…". Status text now sits inside the bar at
        // the left without overlapping neighbouring labels.
        let mut setup = Setup::first_import(None);
        setup.basic_view = false;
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
            "Current Operation",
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
        // Preparing/Working sit inside their bars at the left:
        // Preparing at the panel edge, Working just right of the
        // Current Operation label.
        let preparing = texts
            .iter()
            .find(|(text, _)| text == "Preparing…")
            .unwrap()
            .1;
        assert!(preparing.left() < 30., "Preparing… at {}", preparing.left());
        let working = texts.iter().find(|(text, _)| text == "Working…").unwrap().1;
        assert!(
            working.left() > 100. && working.left() < 210.,
            "Working… at {}",
            working.left()
        );
    }

    #[test]
    fn forwarded_script_log_updates_overall_bar_without_visible_json() {
        let mut setup = Setup::first_import(None);
        setup.basic_view = false;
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
            false,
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
            false,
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
        setup.basic_view = false;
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
        setup.basic_view = false;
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
            false,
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

    #[cfg(unix)]
    #[test]
    fn legacy_home_broken_symlinks_are_explicit_not_missing() {
        let base = std::env::temp_dir().join(format!(
            "atlas-home-migration-link-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let legacy = base.join("Subnautica Atlas Distribution");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("retained"), b"original").unwrap();
        // Broken symlink at Atlas: not an empty slot to rename over.
        std::os::unix::fs::symlink(base.join("missing"), base.join("Atlas")).unwrap();
        let _ = crate::persistence::take_notices();
        assert_eq!(migrate_home(&base), base.join("Atlas"));
        assert!(base.join("Atlas").is_symlink(), "broken link left in place");
        assert_eq!(std::fs::read(legacy.join("retained")).unwrap(), b"original");
        assert!(
            crate::persistence::take_notices()
                .iter()
                .any(|n| n.contains("broken symbolic link")),
            "broken symlink must be reported explicitly"
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
