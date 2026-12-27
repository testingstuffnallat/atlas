//! UI for replacing or deleting imported datasets. File ownership comes from the
//! shared authored catalog; this module does not implement extraction itself.
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, mpsc},
    thread,
};
#[derive(Clone, Deserialize)]
pub struct Part {
    pub key: String,
    pub group: String,
    pub label: String,
    pub files: Vec<String>,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub games: Vec<String>,
}
fn catalog() -> &'static [Part] {
    static CATALOG: OnceLock<Vec<Part>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../distribution/data-sections.json"))
            .expect("Authored dataset catalog")
    })
}
pub fn parts() -> Vec<&'static Part> {
    parts_for(crate::game_profile::active())
}
pub fn parts_for(game: atlas_core::Game) -> Vec<&'static Part> {
    catalog()
        .iter()
        .filter(|p| {
            // An empty games list means every game; a listed id must
            // parse and match, so a typo hides the part instead of
            // offering it for the wrong game.
            p.games.is_empty()
                || p.games
                    .iter()
                    .any(|g| atlas_core::Game::from_id(g) == Ok(game))
        })
        .collect()
}

/// Advanced setup parts: every Import Data catalogue part except
/// terrain/mesh/textures, which Map Data represents granularly as
/// Grids, Mesh, Palette, Mapping and Mesh Depth. Driving setup
/// from this same catalogue keeps parity structural.
pub fn setup_parts(game: atlas_core::Game) -> Vec<&'static Part> {
    parts_for(game)
        .into_iter()
        .filter(|part| !matches!(part.key.as_str(), "terrain" | "mesh3d" | "terrain-colours"))
        .collect()
}

/// Default-off unfinished model sections. They live in their own
/// collapsed Unfinished group in setup and Import Data, never
/// mixed into ordinary Map/Tools groups or their completeness.
pub const UNFINISHED_KEYS: [&str; 4] = [
    "aurora-models",
    "base-models",
    "object-models",
    "fragment-models",
];

pub fn is_unfinished_part(key: &str) -> bool {
    UNFINISHED_KEYS.contains(&key)
}

/// Every other supported setup part defaults on, preserving
/// previous effective defaults (Map extras previously imported
/// with the core map).
pub fn setup_part_default(key: &str) -> bool {
    !is_unfinished_part(key)
}

pub fn default_setup_sections(game: atlas_core::Game) -> BTreeSet<String> {
    setup_parts(game)
        .into_iter()
        .filter(|part| setup_part_default(&part.key))
        .map(|part| part.key.clone())
        .collect()
}

/// Direct prerequisites of one setup part, from catalogue
/// `requires` file ownership plus implicit tool inputs.
pub fn setup_part_dependencies(game: atlas_core::Game, key: &str) -> Vec<String> {
    let parts = setup_parts(game);
    let Some(part) = parts.iter().find(|part| part.key == key) else {
        return Vec::new();
    };
    let mut dependencies: BTreeSet<String> = BTreeSet::new();
    for required in &part.requires {
        if let Some(owner) = parts.iter().find(|owner| {
            owner.key != key
                && owner.files.iter().any(|file| {
                    file == required
                        || required.starts_with(&format!("{file}/"))
                        || file.starts_with(&format!("{required}/"))
                })
        }) {
            dependencies.insert(owner.key.clone());
        }
    }
    // Implicit inputs the catalogue does not list as owned-file
    // requirements: planning reads overlay sites; encyclopedia
    // details join on world/item/sites/recipes/events.
    let implicit: &[&str] = match key {
        "planning" => &["sites"],
        "encyclopedia-details" => &["world", "item-data", "sites", "recipes", "event-entries"],
        _ => &[],
    };
    for dependency in implicit {
        if parts.iter().any(|part| part.key == *dependency) {
            dependencies.insert((*dependency).to_owned());
        }
    }
    dependencies.into_iter().collect()
}

/// Toggle one setup section with visible dependencies: checking
/// auto-checks transitive prerequisites; unchecking unchecks
/// transitive dependents.
pub fn toggle_setup_section(
    selected: &mut BTreeSet<String>,
    game: atlas_core::Game,
    key: &str,
    value: bool,
) {
    if value {
        let mut stack = vec![key.to_owned()];
        while let Some(current) = stack.pop() {
            if selected.insert(current.clone()) {
                stack.extend(setup_part_dependencies(game, &current));
            }
        }
    } else {
        selected.remove(key);
        loop {
            let dependents: Vec<String> = selected
                .iter()
                .filter(|candidate| {
                    setup_part_dependencies(game, candidate)
                        .iter()
                        .any(|dependency| !selected.contains(dependency))
                })
                .cloned()
                .collect();
            if dependents.is_empty() {
                break;
            }
            for dependent in dependents {
                selected.remove(&dependent);
            }
        }
    }
}

/// Expand legacy grouped setup selections to exact catalogue
/// parts, dropping unsupported keys for the game.
pub fn expand_setup_sections(
    game: atlas_core::Game,
    keys: impl IntoIterator<Item = String>,
) -> BTreeSet<String> {
    let valid: BTreeSet<String> = setup_parts(game)
        .into_iter()
        .map(|part| part.key.clone())
        .collect();
    let mut expanded = BTreeSet::new();
    for key in keys {
        let parts: &[&str] = match key.as_str() {
            "encyclopedia" => &[
                "encyclopedia-entries",
                "encyclopedia-images",
                "encyclopedia-details",
            ],
            "crafting" => &["recipes", "icons"],
            "events" => &["event-entries", "audio"],
            _ => &[key.as_str()],
        };
        for part in parts {
            if valid.contains(*part) {
                expanded.insert((*part).to_owned());
            }
        }
    }
    expanded
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SectionStatus {
    Imported,
    Partial,
    FailedImport,
}

/// Setup badge state for one section: status plus actual imported
/// bytes, so reopened setup shows "Imported, 55.6 MB" from the
/// same inventory Import Data reports, not an estimate.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SectionState {
    pub status: SectionStatus,
    pub bytes: u64,
}

/// Imported/Failed status per setup part, cached by file metadata
/// stamp checked at most four times a second. Reopened setup over
/// existing data shows badges without per-frame filesystem walks.
pub fn section_statuses_cached(
    game: atlas_core::Game,
    root: &Path,
) -> BTreeMap<String, SectionState> {
    type Stamp = Vec<(String, u64, u128)>;
    struct Cached {
        stamp: Stamp,
        checked_at: std::time::Instant,
        statuses: BTreeMap<String, SectionState>,
    }
    static CACHE: OnceLock<
        std::sync::Mutex<std::collections::HashMap<(atlas_core::Game, PathBuf), Cached>>,
    > = OnceLock::new();
    fn file_stamp(path: &Path) -> (u64, u128) {
        std::fs::metadata(path)
            .map(|metadata| {
                (
                    metadata.len(),
                    metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|duration| duration.as_nanos())
                        .unwrap_or(0),
                )
            })
            .unwrap_or_default()
    }
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let key = (game, root.to_path_buf());
    {
        let cache = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.get(&key)
            && entry.checked_at.elapsed() < std::time::Duration::from_millis(250)
        {
            return entry.statuses.clone();
        }
    }
    let failures_path = crate::import_failures::path_for_data(root);
    let mut stamp: Stamp = vec![(
        "import-failures".into(),
        file_stamp(&failures_path).0,
        file_stamp(&failures_path).1,
    )];
    for part in setup_parts(game) {
        for file in &part.files {
            let (len, modified) = file_stamp(&root.join(file));
            stamp.push((file.clone(), len, modified));
        }
    }
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = cache.get_mut(&key)
        && entry.stamp == stamp
    {
        entry.checked_at = std::time::Instant::now();
        return entry.statuses.clone();
    }
    let failures = crate::import_failures::failures_for_data(root);
    let mut statuses = BTreeMap::new();
    for part in setup_parts(game) {
        let mut present = 0usize;
        let mut bytes = 0u64;
        for file in &part.files {
            let (count, file_bytes) = size(&root.join(file));
            if count > 0 && file_bytes > 0 {
                present += 1;
                bytes += file_bytes;
            }
        }
        if failures.contains_key(&part.key) {
            statuses.insert(
                part.key.clone(),
                SectionState {
                    status: SectionStatus::FailedImport,
                    bytes,
                },
            );
        } else if present == part.files.len() && !part.files.is_empty() {
            statuses.insert(
                part.key.clone(),
                SectionState {
                    status: SectionStatus::Imported,
                    bytes,
                },
            );
        } else if present > 0 {
            statuses.insert(
                part.key.clone(),
                SectionState {
                    status: SectionStatus::Partial,
                    bytes,
                },
            );
        }
    }
    cache.insert(
        key,
        Cached {
            stamp,
            checked_at: std::time::Instant::now(),
            statuses: statuses.clone(),
        },
    );
    statuses
}

/// Entire-section key for a catalog group. Most groups use their
/// lowercase name, but Planning's tab is Tools and "planning"
/// already names one part in that group: using it for the entire
/// section imported only that part, so a failed sibling part stayed
/// Failed Import after a 100% Tools reimport. Base Planning uses
/// its part key, whose result line is a single token.
pub fn group_key(group: &str) -> String {
    match group {
        "Planning" => "tools".into(),
        "Base Planning" => "base-planner".into(),
        other => other.to_lowercase(),
    }
}

/// Catalog group an entire-section key imports, if any.
fn group_for_key(key: &str) -> Option<&'static str> {
    match key {
        "map" => Some("Map"),
        "encyclopedia" => Some("Encyclopedia"),
        "crafting" => Some("Crafting"),
        "events" => Some("Events"),
        "base-planner" | "base planning" => Some("Base Planning"),
        "tools" => Some("Planning"),
        _ => None,
    }
}

/// Option keys a section import attempts: the key itself plus every
/// catalog part it imports, so per-part success evidence in the log
/// can clear each part's previous Failed Import.
pub fn section_option_keys(game: atlas_core::Game, key: &str) -> Vec<String> {
    let mut keys = vec![key.to_owned()];
    if key == "all" {
        // All Import Data reimports the ordinary defaults; it must
        // not claim or clear Unfinished parts it does not attempt.
        keys.extend(
            parts_for(game)
                .into_iter()
                .filter(|part| !is_unfinished_part(&part.key))
                .map(|part| part.key.clone()),
        );
    } else if key == "unfinished" {
        keys.extend(
            parts_for(game)
                .into_iter()
                .filter(|part| is_unfinished_part(&part.key))
                .map(|part| part.key.clone()),
        );
    } else if let Some(group) = group_for_key(key) {
        keys.extend(
            parts_for(game)
                .into_iter()
                .filter(|part| part.group == group && !is_unfinished_part(&part.key))
                .map(|part| part.key.clone()),
        );
    }
    keys.sort();
    keys.dedup();
    keys
}

// Map datasets are loaded together; replacing one invalidates the current in-memory map.
pub fn affects_map(key: &str) -> bool {
    key == "all"
        || key == "map"
        || !matches!(
            key,
            "mesh3d" | "terrain-colours" | "aurora-models" | "base-models" | "object-models"
        ) && catalog().iter().any(|p| p.key == key && p.group == "Map")
}
fn owned_for(game: atlas_core::Game, key: &str) -> Vec<String> {
    parts_for(game)
        .iter()
        .filter(|p| {
            // All totals honestly include imported Unfinished data;
            // ordinary group totals exclude it, and Unfinished owns
            // exactly its own parts.
            key == "all"
                || p.key == key
                || (key == "unfinished" && is_unfinished_part(&p.key))
                || (group_for_key(key).is_some_and(|group| p.group == group)
                    && !is_unfinished_part(&p.key))
        })
        .flat_map(|p| p.files.clone())
        .collect()
}
fn size(path: &Path) -> (u64, u64) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() {
        return (0, 0);
    }
    if meta.is_file() {
        return (1, meta.len());
    }
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| size(&e.path()))
        .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
}
/// One immutable filesystem summary. Shared directories are counted once, then
/// reused for section totals and every subsequent UI frame.
struct Snapshot {
    game: atlas_core::Game,
    root: PathBuf,
    /// Per-row (files, bytes, partial), computed once in the
    /// background snapshot instead of cloning catalog file lists
    /// for every row on every frame.
    totals: BTreeMap<String, (u64, u64, bool)>,
    terrain: Option<String>,
    invalid_events: bool,
}
impl Snapshot {
    fn read(game: atlas_core::Game, root: &Path) -> Self {
        let catalog = parts_for(game);
        let paths: BTreeSet<_> = catalog
            .iter()
            .flat_map(|p| p.files.iter().chain(&p.requires))
            .cloned()
            .collect();
        let sizes = catalog
            .iter()
            .flat_map(|p| &p.files)
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|p| {
                let value = size(&root.join(&p));
                (p, value)
            })
            .collect::<BTreeMap<_, _>>();
        // Presence means content, not an empty shell: a zero-byte
        // file or empty directory is a dropped section and must
        // read as Partial/Not imported, never as complete.
        let present: BTreeSet<String> = paths
            .iter()
            .filter(|p| {
                sizes
                    .get(*p)
                    .map(|(count, bytes)| *count > 0 && *bytes > 0)
                    .unwrap_or_else(|| {
                        let (count, bytes) = size(&root.join(p));
                        count > 0 && bytes > 0
                    })
            })
            .cloned()
            .collect();
        #[derive(Deserialize)]
        struct Manifest {
            terrain: Option<Terrain>,
        }
        #[derive(Deserialize)]
        struct Terrain {
            source: Option<String>,
            pixel_metres: Option<f64>,
        }
        // Ignore the potentially large hash index rather than building a JSON tree.
        let terrain = std::fs::File::open(root.join("manifest.json"))
            .ok()
            .and_then(|file| {
                use std::io::Read;
                serde_json::from_reader::<_, Manifest>(std::io::BufReader::new(
                    file.take(64 * 1024 * 1024),
                ))
                .ok()
            })
            .and_then(|manifest| manifest.terrain)
            .and_then(|terrain| {
                let source = match terrain.source.as_deref() {
                    Some("CompiledOctreesCache/LOD0") => "Full Terrain",
                    Some("WorldMeshes/Mini2") => "Mini2 Scanner",
                    _ => "Terrain",
                };
                terrain
                    .pixel_metres
                    .map(|metres| format!("{source} – {metres} m grid"))
            });
        // Import Data must not present Events as successfully imported
        // when the Events tab will reject the same file. Legacy blank
        // goal records are accepted by the shared loader; genuine
        // duplicates and malformed named records are not.
        let invalid_events =
            present.contains("events.json") && crate::events::load_document(root).is_err();
        let artifacts_root = atlas_core::map_artifacts::artifacts_root(root);
        let artifacts = ["grids", "meshes", "palette", "mappings"]
            .iter()
            .map(|name| size(&artifacts_root.join(name)))
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        let mesh_depth = size(&artifacts_root.join("mesh-depth"));
        let mut totals: BTreeMap<String, (u64, u64, bool)> = BTreeMap::new();
        let mut row_keys: Vec<String> = vec!["all".into(), "unfinished".into()];
        for group in [
            "Map",
            "Encyclopedia",
            "Crafting",
            "Events",
            "Base Planning",
            "Planning",
        ] {
            row_keys.push(group_key(group));
        }
        row_keys.extend(catalog.iter().map(|part| part.key.clone()));
        for key in row_keys {
            let owned = owned_for(game, &key);
            let mut total = owned
                .iter()
                .filter_map(|path| sizes.get(path))
                .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
            if matches!(key.as_str(), "all" | "map") {
                total.0 += artifacts.0;
                total.1 += artifacts.1;
            }
            if matches!(key.as_str(), "all" | "unfinished") {
                total.0 += mesh_depth.0;
                total.1 += mesh_depth.1;
            }
            // Completeness is ordinary-only for All: absent
            // Unfinished data never makes a complete ordinary
            // dataset read Partial. Unfinished itself is partial
            // when only some of its parts are present.
            let partial_owned: Vec<String> = if key == "all" {
                catalog
                    .iter()
                    .filter(|part| !is_unfinished_part(&part.key))
                    .flat_map(|part| part.files.clone())
                    .collect()
            } else {
                owned.clone()
            };
            let partial = partial_owned.iter().any(|name| {
                !name.ends_with("icons.json")
                    && !name.ends_with("event-audio.json")
                    && !present.contains(name)
            });
            totals.insert(key, (total.0, total.1, partial));
        }
        Self {
            game,
            root: root.to_path_buf(),
            totals,
            terrain,
            invalid_events,
        }
    }
    fn status(&self, key: &str) -> (u64, u64) {
        self.totals
            .get(key)
            .map(|(count, bytes, _)| (*count, *bytes))
            .unwrap_or_default()
    }
    fn partial(&self, key: &str) -> bool {
        self.totals.get(key).is_some_and(|(_, _, partial)| *partial)
    }
}
fn amount(bytes: u64) -> String {
    crate::format::size_bytes(bytes)
}
pub enum Action {
    Restart,
    Import(String),
    Delete(String),
    Profile(crate::map_imports::Request),
}
#[derive(Default)]
pub struct Manager {
    confirm: Option<(String, String)>,
    snapshot: Option<Snapshot>,
    status_receiver: Option<mpsc::Receiver<Snapshot>>,
    status_dirty: bool,
    status_failed: bool,
    /// Failure record parsed once per metadata change, shared by
    /// every row in a frame instead of re-reading and re-parsing
    /// import-failures.json per row per frame.
    failures_cache: Option<(
        PathBuf,
        (u64, u128),
        Arc<BTreeMap<String, crate::import_failures::Failure>>,
    )>,
    worker: Option<mpsc::Receiver<(String, Result<(), String>)>>,
    worker_key: String,
    pub message: Option<String>,
    pub imports_busy: bool,
}
impl Manager {
    pub fn invalidate(&mut self) {
        self.status_dirty = true;
        self.status_failed = false;
        self.failures_cache = None;
    }
    fn failures(&mut self, root: &Path) -> Arc<BTreeMap<String, crate::import_failures::Failure>> {
        let path = crate::import_failures::path_for_data(root);
        let stamp = std::fs::metadata(&path)
            .map(|metadata| {
                (
                    metadata.len(),
                    metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|duration| duration.as_nanos())
                        .unwrap_or(0),
                )
            })
            .unwrap_or_default();
        if let Some((cached_root, cached_stamp, failures)) = &self.failures_cache
            && cached_root == root
            && *cached_stamp == stamp
        {
            return failures.clone();
        }
        let failures = Arc::new(crate::import_failures::failures_for_data(root));
        self.failures_cache = Some((root.to_path_buf(), stamp, failures.clone()));
        failures
    }
    fn refresh_status(&mut self, ctx: &egui::Context, game: atlas_core::Game, root: &Path) {
        if let Some(result) = crate::worker::poll(&mut self.status_receiver) {
            match result {
                Ok(snapshot) if snapshot.root == root && snapshot.game == game => {
                    self.snapshot = Some(snapshot)
                }
                Ok(_) => {}
                Err(error) => {
                    self.message = Some(error.into());
                    self.status_failed = true;
                }
            }
        }
        let needs_read = !self.status_failed
            && (self.status_dirty
                || self
                    .snapshot
                    .as_ref()
                    .is_none_or(|s| s.root != root || s.game != game));
        if needs_read && self.status_receiver.is_none() {
            self.status_dirty = false;
            let root = root.to_path_buf();
            self.status_receiver = Some(crate::worker::spawn(ctx.clone(), move || {
                Snapshot::read(game, &root)
            }));
        }
        if self.status_receiver.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    fn cached_status(&self, game: atlas_core::Game, root: &Path, key: &str) -> (u64, u64) {
        self.snapshot
            .as_ref()
            .filter(|s| s.root == root && s.game == game)
            .map(|s| s.status(key))
            .unwrap_or_default()
    }
    pub fn is_busy(&self) -> bool {
        self.worker.is_some()
    }
    pub fn poll(&mut self) -> Option<(String, Result<(), String>)> {
        let result = crate::worker::poll(&mut self.worker)?
            .unwrap_or_else(|error| (self.worker_key.clone(), Err(error.into())));
        self.invalidate();
        self.message = Some(match &result.1 {
            Ok(()) => {
                "Imported data deleted. Your saved plans, markers and checklists were kept.".into()
            }
            Err(e) => e.clone(),
        });
        Some(result)
    }
    pub fn delete(&mut self, game: atlas_core::Game, root: PathBuf, key: String) {
        let (tx, rx) = mpsc::channel();
        self.worker_key = key.clone();
        self.worker = Some(rx);
        self.message = Some("Deleting imported data…".into());
        thread::spawn(move || {
            let mut command = crate::process::command(crate::setup::local_python());
            // Same pinned root environment as imports: the delete
            // helper must not write caches/temp outside the Atlas
            // root, and it runs for this job's game, not whichever
            // game happens to be active when it finishes.
            crate::setup::pin_root_env(&mut command, &crate::setup::app_dir(), game.id());
            command
                .arg(crate::setup::resources().join("importer/manage_data.py"))
                .arg("--data")
                .arg(&root)
                .arg("--delete")
                .arg(&key)
                .arg("--atlas-root")
                .arg(crate::setup::app_dir());
            let state_root = root;
            let result = crate::process::output_capped(
                &mut command,
                std::time::Duration::from_secs(300),
                1024 * 1024,
                1024 * 1024,
            )
            .and_then(|o| {
                if o.status.success() {
                    Ok(())
                } else {
                    Err(String::from_utf8_lossy(&o.stderr).trim().to_owned())
                }
            });
            if result.is_ok() {
                // Deleting a group clears its member options, and
                // deleting a part clears composites it feeds, so a
                // stale Failed Import cannot outlive the data.
                let mut keys = vec![key.clone()];
                keys.extend(section_option_keys(game, &key));
                for feature in [
                    "encyclopedia",
                    "crafting",
                    "base-planner",
                    "planning",
                    "field-guide",
                    "events",
                    "audio",
                    "aurora-models",
                    "base-models",
                    "object-models",
                    "map",
                    "map-textures",
                ] {
                    if crate::import_failures::gate_keys(feature).contains(&key.as_str()) {
                        keys.push(feature.to_owned());
                    }
                }
                if matches!(key.as_str(), "all" | "map" | "unfinished") {
                    keys.extend(
                        crate::import_failures::failures_for_data(&state_root)
                            .into_keys()
                            .filter(|k| {
                                k.starts_with("map-artifact:")
                                    && (key != "map" || !k.starts_with("map-artifact:mesh-depth:"))
                                    && (key != "unfinished"
                                        || k.starts_with("map-artifact:mesh-depth:"))
                            }),
                    );
                }
                if key == "all" {
                    keys = crate::import_failures::failures_for_data(&state_root)
                        .into_keys()
                        .collect();
                }
                let state_dir = crate::import_failures::state_dir_for_data(&state_root);
                if let Err(error) = crate::import_failures::clear(&state_dir, keys) {
                    crate::persistence::notice(error);
                }
            }
            let _ = tx.send((key, result));
        });
    }
    fn row(
        &mut self,
        ui: &mut egui::Ui,
        game: atlas_core::Game,
        root: &Path,
        key: &str,
        label: &str,
        _requires: &[String],
        failures: &BTreeMap<String, crate::import_failures::Failure>,
    ) -> Option<Action> {
        let snapshot = self
            .snapshot
            .as_ref()
            .filter(|s| s.root == root && s.game == game);
        let (count, bytes) = self.cached_status(game, root, key);
        let mut action = None;
        // A row is Failed Import when its own key, any catalog part
        // in its group, or any option key feeding its feature last
        // failed. Group keys are lowercase group names ("base
        // planning"), which never equal option keys ("base-planner"),
        // so the mapping must be explicit.
        let feature_keys: &[&str] = match key {
            "encyclopedia" => crate::import_failures::gate_keys("encyclopedia"),
            "crafting" => crate::import_failures::gate_keys("crafting"),
            "events" => crate::import_failures::gate_keys("events"),
            "audio" => crate::import_failures::gate_keys("audio"),
            "base-planner" | "base planning" => crate::import_failures::gate_keys("base-planner"),
            // Entire Tools section only: the planning part row must
            // not read Failed Import for a sibling part's failure.
            "tools" => &["tools", "planning", "field-guide"],
            "unfinished" => &[
                "unfinished",
                "aurora-models",
                "base-models",
                "object-models",
                "fragment-models",
            ],
            "map" => &[
                "map",
                "map-mesh",
                "map-textures",
                "world",
                "terrain",
                "mesh3d",
                "terrain-colours",
                "item-data",
                "sites",
                "world_features",
            ],
            _ => &[],
        };
        let unfinished_failure = |failure_key: &str| {
            is_unfinished_part(failure_key)
                || failure_key == "unfinished"
                || failure_key.starts_with("map-artifact:mesh-depth:")
        };
        let failed = (snapshot.is_some_and(|s| s.invalid_events)
            && matches!(key, "all" | "events" | "event-entries"))
            || failures.contains_key(key)
            || feature_keys.iter().any(|k| failures.contains_key(*k))
            || (key == "all" && failures.keys().any(|k| !unfinished_failure(k)))
            || (key == "unfinished" && failures.keys().any(|k| unfinished_failure(k)))
            || (key == "map"
                && failures.keys().any(|k| {
                    k.starts_with("map:")
                        || (k.starts_with("map-artifact:")
                            && !k.starts_with("map-artifact:mesh-depth:"))
                }))
            || parts_for(game).iter().any(|part| {
                group_for_key(key).is_some_and(|group| part.group == group)
                    && !is_unfinished_part(&part.key)
                    && failures.contains_key(&part.key)
            });
        let status = if failed {
            "Failed Import".into()
        } else if snapshot.is_none() {
            "Loading section sizes…".into()
        } else if count == 0 {
            "Not imported".into()
        } else {
            format!(
                "{}{}, {}",
                if snapshot.is_some_and(|s| s.partial(key)) {
                    "Partial, "
                } else {
                    ""
                },
                crate::format::plural(count, "file", "files"),
                amount(bytes)
            )
        };
        let terrain = (key == "terrain" && count > 0)
            .then(|| snapshot.and_then(|s| s.terrain.clone()))
            .flatten();
        // Deliberately not an `egui::Grid`: a grid bootstraps column
        // widths from the previous frame, so inside the wrap-mode
        // scroll areas labels and statuses wrapped to the minimum
        // column width on frame one and the columns never grew back,
        // leaving a narrow column of two-line rows with the rest of
        // the tab empty. Here the row spans the full available
        // width: measured buttons pinned to the right edge, and the
        // remaining width split between label and status so both fit
        // on one line at a typical window width. Below the width
        // where label, status and both buttons can share a line,
        // the row stacks: label, status, then buttons. Widths
        // derive from the available width alone, so every row in a
        // section lines up.
        let gap = crate::ui_polish::SPACE_LG;
        // A failed or missing section offers "Import"; existing
        // data offers "Reimport", matching Map Imports. Ellipsis
        // is only for the Delete confirmation dialog.
        let import_label = if count == 0 || failed {
            "Import"
        } else {
            "Reimport"
        };
        let import_width = crate::ui_polish::button_width(ui, "Reimport");
        let delete_width = crate::ui_polish::button_width(ui, "Delete…");
        let available = ui.available_width();
        let stacked = available < import_width + delete_width + gap * 3.0 + 320.0;
        let text_width = (available - import_width - delete_width - gap * 3.0).max(0.0);
        let label_width = if stacked {
            available
        } else {
            (text_width * 0.55)
                .clamp(140.0, 560.0)
                .min((text_width - 120.0).max(80.0))
        };
        let status_width = if stacked {
            available
        } else {
            text_width - label_width
        };
        let row_height = crate::ui_polish::row_height(ui);
        let display = crate::identifiers::id_label(label, key);
        let status_text = egui::RichText::new(&status);
        let status_text = if failed {
            status_text.color(crate::ui_polish::RED())
        } else {
            status_text.weak()
        };
        // One content closure for both layouts: wide rows lay the
        // parts out left to right, narrow rows stack them.
        let mut content = |ui: &mut egui::Ui| {
            crate::ui_polish::list_label(ui, label_width, egui::RichText::new(&display), &display)
                .hover_text_once(&display);
            ui.vertical(|ui| {
                ui.set_width(status_width);
                crate::ui_polish::list_label(ui, status_width, status_text.clone(), &status);
                if let Some(terrain) = &terrain {
                    crate::ui_polish::list_label(
                        ui,
                        status_width,
                        egui::RichText::new(terrain).weak(),
                        terrain,
                    );
                }
            });
            let mut buttons = |ui: &mut egui::Ui| {
                // Missing prerequisites are auto-imported first by
                // the importer, so the button stays enabled alone.
                let button = ui.add_enabled(
                    self.worker.is_none() && snapshot.is_some(),
                    egui::Button::new(import_label).min_size(egui::vec2(import_width, row_height)),
                );
                if snapshot.is_none() {
                    button.disabled_hover_text_once("Calculating imported sizes…");
                } else if self.worker.is_some() {
                    button.disabled_hover_text_once("Wait for the current deletion to finish.");
                } else if button.clicked() {
                    action = Some(Action::Import(key.into()));
                }
                // No Delete button at all when nothing is imported:
                // a disabled danger button still reads as an action.
                // The reserved width keeps rows aligned.
                if count == 0 {
                    ui.allocate_exact_size(
                        egui::vec2(delete_width, row_height),
                        egui::Sense::hover(),
                    );
                    return;
                }
                let delete = ui.add_enabled(
                    self.worker.is_none() && !self.imports_busy,
                    crate::ui_polish::danger_button("Delete…")
                        .min_size(egui::vec2(delete_width, row_height)),
                );
                if self.worker.is_some() || self.imports_busy {
                    delete.disabled_hover_text_once(
                        "Wait for the current import or deletion to finish.",
                    );
                } else if delete.clicked() {
                    self.confirm = Some((key.into(), label.into()));
                }
            };
            if stacked {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    buttons(ui);
                });
            } else {
                buttons(ui);
            }
        };
        if stacked {
            ui.vertical(|ui| content(ui));
        } else {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                content(ui);
            });
        }
        action
    }
    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        game: atlas_core::Game,
        root: &Path,
        restart: bool,
        mesh_depth_enabled: bool,
    ) -> Option<Action> {
        self.refresh_status(ctx, game, root);
        let failures = self.failures(root);
        let mut action = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_polish::page_header(ui, "Import Data");
            ui.horizontal_wrapped(|ui| {
                crate::ui_polish::path_label(ui, &root.display().to_string());
                let refresh = ui.add_enabled(
                    self.status_receiver.is_none(),
                    egui::Button::new("Refresh Sizes"),
                );
                if self.status_receiver.is_some() {
                    refresh
                        .clone()
                        .disabled_hover_text_once("Already refreshing…");
                }
                if refresh.clicked() {
                    self.invalidate();
                    atlas_core::map_artifacts::invalidate_status_cache(game, root);
                    ctx.request_repaint();
                }
                if self.status_receiver.is_some() {
                    ui.spinner();
                }
            });
            if let Some(message) = &self.message {
                ui.label(message);
            }
            if restart {
                ui.label("Restart Atlas to load changed map data.");
                let restart_button = ui.add_enabled(
                    !self.is_busy() && !self.imports_busy,
                    egui::Button::new("Restart Atlas"),
                );
                if self.is_busy() || self.imports_busy {
                    restart_button
                        .clone()
                        .disabled_hover_text_once("Wait for imports and deletions to finish.");
                }
                if restart_button.clicked() {
                    action = Some(Action::Restart);
                }
            }
            let mut sections_open = None;
            crate::ui_polish::expand_collapse_all(ui, &mut sections_open);
            crate::ui_polish::central_scroll(ui, "import-data-scroll", |ui| {
                if let Some(a) = self.row(ui, game, root, "all", "All Import Data", &[], &failures)
                {
                    action = Some(a)
                }
                // Display names match the tabs; internal group names
                // and keys (e.g. "Planning"/"planning") stay as stored.
                for (group, display) in [
                    ("Map", "Map"),
                    ("Encyclopedia", "Encyclopedia"),
                    ("Crafting", "Crafting"),
                    ("Events", "Events"),
                    ("Base Planning", "Base Planning"),
                    ("Planning", "Tools"),
                ] {
                    crate::ui_polish::collapsing_section_state(
                        ui,
                        &format!("game-data-{group}"),
                        display,
                        // Primary group open by default, the rest closed.
                        group == "Map",
                        sections_open,
                        |ui| {
                            let key = group_key(group);
                            if let Some(a) =
                                self.row(ui, game, root, &key, "Entire Section", &[], &failures)
                            {
                                action = Some(a)
                            }
                            for part in parts_for(game).into_iter().filter(|p| {
                                p.group == group
                                    && !is_unfinished_part(&p.key)
                                    // Terrain grids, mesh and palette/
                                    // mapping are modular artifacts,
                                    // managed in Map Imports below.
                                    && !matches!(
                                        p.key.as_str(),
                                        "terrain" | "mesh3d" | "terrain-colours"
                                    )
                            }) {
                                if let Some(a) = self.row(
                                    ui,
                                    game,
                                    root,
                                    &part.key,
                                    &part.label,
                                    &part.requires,
                                    &failures,
                                ) {
                                    action = Some(a)
                                }
                            }
                        },
                    );
                    if group == "Map" {
                        crate::ui_polish::collapsing_section_state(
                            ui,
                            "game-data-map-imports",
                            "Map Imports",
                            true,
                            sections_open,
                            |ui| {
                                if let Some(request) = crate::map_imports::panel(
                                    ui,
                                    game,
                                    root,
                                    self.is_busy(),
                                    mesh_depth_enabled,
                                ) {
                                    action = Some(Action::Profile(request));
                                }
                            },
                        );
                    }
                }
                crate::ui_polish::collapsing_section_state(
                    ui,
                    "game-data-unfinished",
                    "Unfinished",
                    false,
                    sections_open,
                    |ui| {
                        if let Some(a) = self.row(
                            ui,
                            game,
                            root,
                            "unfinished",
                            "Entire Section",
                            &[],
                            &failures,
                        ) {
                            action = Some(a)
                        }
                        for part in parts_for(game)
                            .into_iter()
                            .filter(|part| is_unfinished_part(&part.key))
                        {
                            if let Some(a) = self.row(
                                ui,
                                game,
                                root,
                                &part.key,
                                &part.label,
                                &part.requires,
                                &failures,
                            ) {
                                action = Some(a)
                            }
                        }
                        if mesh_depth_enabled
                            && let Some(request) =
                                crate::map_imports::mesh_depth_panel(ui, game, root, self.is_busy())
                        {
                            action = Some(Action::Profile(request));
                        }
                    },
                );
            });
        });
        if let Some((key, label)) = self.confirm.clone() {
            crate::ui_polish::dialog_window(
                ctx,
                "Delete imported data?",
                None,
                crate::ui_polish::DialogOptions::default().anchor_center(),
                |ui| {
                    ui.label(format!(
                        "Delete {} ({})?",
                        crate::identifiers::id_label(&label, &key),
                        amount(self.cached_status(game, root, &key).1)
                    ));
                    ui.label("Saved plans, markers and checklists are kept.");
                    if affects_map(&key) {
                        ui.label(
                            "The map will be unavailable until its missing sections are imported again.",
                        );
                    }
                    crate::ui_polish::button_group(ui, |ui| {
                        if ui.button("Cancel").clicked() {
                            self.confirm = None;
                        }
                        let delete = ui.add_enabled(
                            !self.imports_busy,
                            crate::ui_polish::danger_button("Delete Data"),
                        );
                        if self.imports_busy {
                            delete
                                .disabled_hover_text_once("Wait for the current import to finish.");
                        } else if delete.clicked() {
                            self.confirm = None;
                            action = Some(Action::Delete(key));
                        }
                    });
                },
            );
        }
        if self.worker.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_counts_modular_artifacts_without_views() {
        let root =
            std::env::temp_dir().join(format!("atlas-manager-artifacts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let grid = root.join("map-artifacts/grids/full-1m");
        std::fs::create_dir_all(&grid).unwrap();
        std::fs::write(grid.join("biomes.bin"), [0u8; 16]).unwrap();
        let view = root.join("map-artifacts/views/full-1m--full-1m");
        std::fs::create_dir_all(&view).unwrap();
        std::fs::write(view.join("biomes.bin"), [0u8; 16]).unwrap();
        let snapshot = Snapshot::read(atlas_core::Game::Subnautica, &root);
        assert_eq!(snapshot.status("map"), (1, 16));
        assert_eq!(snapshot.status("all").1, 16);
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn tools_entire_section_key_imports_ordinary_planning_parts() {
        // Fragment Models are Unfinished, excluded from Tools and
        // selected through the Unfinished entire-section key.
        assert_eq!(group_key("Planning"), "tools");
        assert_eq!(
            section_option_keys(atlas_core::Game::Subnautica, "tools"),
            ["field-guide", "planning", "tools"]
        );
        assert_eq!(
            section_option_keys(atlas_core::Game::Subnautica, "unfinished"),
            [
                "aurora-models",
                "base-models",
                "fragment-models",
                "object-models",
                "unfinished",
            ]
        );
        assert_eq!(
            section_option_keys(atlas_core::Game::Subnautica, "planning"),
            ["planning"]
        );
        let owned = owned_for(atlas_core::Game::Subnautica, "tools");
        for file in ["planning.json", "commands.json", "field-guide.json"] {
            assert!(
                owned.iter().any(|name| name == file),
                "{file} not owned by tools"
            );
        }
        assert!(!owned.iter().any(|name| name == "fragment-models"));
    }
    #[test]
    fn disconnected_delete_worker_restores_controls_and_reports_the_target() {
        let mut manager = Manager::default();
        let (tx, rx) = mpsc::channel();
        manager.worker = Some(rx);
        manager.worker_key = "recipes".into();
        drop(tx);
        let (key, result) = manager.poll().unwrap();
        assert_eq!(key, "recipes");
        assert!(result.is_err());
        assert!(!manager.is_busy());
        assert!(manager.message.is_some());
    }
    #[test]
    fn status_cache_is_reused_until_invalidated_then_refreshes_in_background() {
        let root = std::env::temp_dir().join(format!("atlas-manager-cache-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("recipes.json"), b"[]").unwrap();
        let ctx = egui::Context::default();
        let mut manager = Manager {
            snapshot: Some(Snapshot::read(atlas_core::Game::Subnautica, &root)),
            ..Default::default()
        };
        assert_eq!(
            manager.cached_status(atlas_core::Game::Subnautica, &root, "recipes"),
            (1, 2)
        );
        std::fs::remove_file(root.join("recipes.json")).unwrap();
        for _ in 0..5 {
            let _ = ctx.run(Default::default(), |ctx| {
                manager.ui(ctx, atlas_core::Game::Subnautica, &root, false, false);
            });
        }
        assert_eq!(
            manager.cached_status(atlas_core::Game::Subnautica, &root, "recipes"),
            (1, 2)
        );
        assert!(
            manager.status_receiver.is_none(),
            "Redraw must not rescan files"
        );
        manager.invalidate();
        manager.refresh_status(&ctx, atlas_core::Game::Subnautica, &root);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while manager.status_receiver.is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
            manager.refresh_status(&ctx, atlas_core::Game::Subnautica, &root);
        }
        assert!(manager.status_receiver.is_none());
        assert_eq!(
            manager.cached_status(atlas_core::Game::Subnautica, &root, "recipes"),
            (0, 0)
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    #[ignore = "requires an explicitly selected local data folder for timing"]
    fn local_game_data_redraw_timing() {
        let root =
            PathBuf::from(std::env::var_os("ATLAS_MANAGER_DATA").expect("Set ATLAS_MANAGER_DATA"));
        let start = std::time::Instant::now();
        let snapshot = Snapshot::read(atlas_core::Game::Subnautica, &root);
        eprintln!("One-time background inventory: {:?}", start.elapsed());
        let mut manager = Manager {
            snapshot: Some(snapshot),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let render = |manager: &mut Manager| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1450., 930.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    manager.ui(ctx, atlas_core::Game::Subnautica, &root, false, false);
                },
            )
        };
        render(&mut manager);
        let start = std::time::Instant::now();
        for _ in 0..60 {
            render(&mut manager);
        }
        eprintln!(
            "Cached Import data redraw: {:?} average",
            start.elapsed() / 60
        );
        assert!(manager.status_receiver.is_none());
    }
    #[test]
    fn manager_is_available_without_map_and_shows_delete_confirmation() {
        let root = std::env::temp_dir().join(format!("atlas-manager-ui-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("recipes.json"), b"[]").unwrap();
        let mut manager = Manager::default();
        let ctx = egui::Context::default();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 1800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                assert!(
                    manager
                        .ui(ctx, atlas_core::Game::Subnautica, &root, false, false)
                        .is_none()
                );
            },
        );
        // Only the primary (Map) group is open by default; the other
        // group headers and Expand all are visible without a map.
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="Crafting"))
        );
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="Expand All"))
        );
        manager.confirm = Some(("recipes".into(), "Recipes".into()));
        let _ = ctx.run(Default::default(), |ctx| {
            manager.ui(ctx, atlas_core::Game::Subnautica, &root, false, false);
        });
        let output = ctx.run(Default::default(), |ctx| {
            manager.ui(ctx, atlas_core::Game::Subnautica, &root, false, false);
        });
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="Delete Data"))
        );
        assert!(root.join("recipes.json").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn import_rows_span_the_tab_width_on_one_line() {
        // Regression: rows sat in a narrow left column with labels
        // and statuses wrapping to two lines and the rest of the tab
        // empty. At a typical window width the label and status fit
        // on one line and the Delete buttons reach the right edge.
        let root = std::env::temp_dir().join(format!("atlas-manager-wide-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("recipes.json"), b"[]").unwrap();
        let mut manager = Manager {
            snapshot: Some(Snapshot::read(atlas_core::Game::Subnautica, &root)),
            ..Default::default()
        };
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
                |ctx| {
                    manager.ui(ctx, atlas_core::Game::Subnautica, &root, false, false);
                },
            ));
        }
        let texts: Vec<_> = output
            .unwrap()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    text.pos,
                    text.galley.size(),
                    text.galley.rows.len(),
                )),
                _ => None,
            })
            .collect();
        let find = |wanted: &str| {
            texts
                .iter()
                .find(|(text, ..)| text == wanted)
                .unwrap_or_else(|| panic!("{wanted:?} not rendered: {texts:?}"))
        };
        // The "All Import Data" status is a single line starting well
        // past the old narrow label column.
        let partial = texts
            .iter()
            .find(|(text, ..)| text.starts_with("Partial"))
            .expect("partial status rendered");
        assert_eq!(partial.3, 1, "status wrapped: {:?}", partial.0);
        assert!(
            partial.1.x > 400.0,
            "status starts at {} in a 1450px tab",
            partial.1.x
        );
        // A long section label fits on one line too. Unfinished
        // models are collapsed by default, so use an ordinary one.
        assert_eq!(find("PDA, Databox, Tablet and Other Sites").3, 1);
        assert!(
            !texts
                .iter()
                .any(|(text, ..)| text == "Wreck, Lifepod and Static Prop Models")
        );
        // Delete buttons are pinned to the right edge of the tab, not
        // stranded beside a narrow column.
        let delete_right = texts
            .iter()
            .filter(|(text, ..)| text == "Delete…")
            .map(|(_, pos, size, _)| pos.x + size.x)
            .fold(0.0_f32, f32::max);
        assert!(
            delete_right > 1300.0,
            "rightmost Delete text ends at {delete_right} in a 1450px tab"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn empty_section_shells_are_not_present() {
        let root = std::env::temp_dir().join(format!(
            "atlas-manager-empty-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("encyclopedia-images")).unwrap();
        std::fs::write(root.join("encyclopedia.json"), b"").unwrap();
        std::fs::write(root.join("recipes.json"), b"[]").unwrap();
        let snapshot = Snapshot::read(atlas_core::Game::Subnautica, &root);
        assert!(snapshot.partial("encyclopedia-entries"));
        assert!(snapshot.partial("encyclopedia-images"));
        assert_eq!(snapshot.status("recipes"), (1, 2));
        assert!(!snapshot.partial("recipes"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn map_sections_require_restart_and_media_sections_do_not() {
        assert!(affects_map("terrain"));
        assert!(!affects_map("mesh3d"));
        assert!(!affects_map("terrain-colours"));
        assert!(affects_map("map"));
        assert!(!affects_map("audio"));
        assert!(!affects_map("icons"));
    }
}
