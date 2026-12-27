//! Persistent per-game failed import options.
//!
//! A graceful optional-section failure still completes the rest of an
//! import, so dataset presence alone cannot prove that option is
//! available. This small state file records the latest failed attempt
//! for each option; a later successful attempt with per-option
//! success evidence clears it (see the import runner).
//!
//! The file lives in the game's state directory: the Atlas root for
//! Subnautica, `games/below-zero` for Below Zero. A legacy flat
//! dataset folder adopted as the root keeps the file inside that
//! folder, never in its parent.
//!
//! A corrupt file is never silently reset: it is backed up beside
//! the original and reported, and until that backup succeeds every
//! option reads as failed (fail closed) and updates refuse to
//! overwrite it. Concurrent updates (two game lanes, a delete beside
//! an import, a second Atlas process) serialise on a lock file so a
//! mark and a clear cannot lose each other's change.

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

/// In-memory failure record. On disk it is the orchestrator's
/// flat `{key: {message, failed_at_unix}}` map, shared with
/// `importer/orchestrator.py`; the older wrapped
/// `{version, failures}` form is read once and rewritten flat.
#[derive(Clone, Debug, Default)]
struct Document {
    failures: BTreeMap<String, Failure>,
}

/// Normalise orchestrator artifact keys to the Rust failure-key
/// form (`grids` -> `grid`, `palette:palette` -> `palette`).
pub fn normalize_key(key: &str) -> String {
    if key == "map-artifact:palette:palette" {
        "map-artifact:palette".into()
    } else if let Some(rest) = key.strip_prefix("map-artifact:grids:") {
        format!("map-artifact:grid:{rest}")
    } else {
        key.to_owned()
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Failure {
    pub message: String,
    pub failed_at_unix: u64,
}

const MAX_BYTES: u64 = 1024 * 1024;

/// State directory for a dataset folder. Normal layout is
/// `<state>/data`; a legacy flat dataset is the state folder itself,
/// so its failure file stays inside the chosen root instead of
/// escaping to the root's parent.
pub fn state_dir_for_data(root: &Path) -> PathBuf {
    if root.file_name().is_some_and(|name| name == "data") {
        root.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.to_path_buf())
    } else {
        root.to_path_buf()
    }
}

pub fn path_for_data(root: &Path) -> PathBuf {
    state_dir_for_data(root).join("import-failures.json")
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
}

enum Load {
    Missing,
    Document(Document),
    /// Present but unreadable/invalid. `error` explains why; the
    /// original bytes are still at the path until a backup moves
    /// them aside.
    Corrupt(String),
}

fn load(path: &Path) -> Load {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Load::Missing,
        Err(error) => return Load::Corrupt(error.to_string()),
    };
    if !metadata.is_file() {
        return Load::Corrupt("not a regular file".into());
    }
    if metadata.len() > MAX_BYTES {
        return Load::Corrupt(format!("unexpectedly large ({} bytes)", metadata.len()));
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => return Load::Corrupt(error.to_string()),
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(error) => return Load::Corrupt(error.to_string()),
    };
    let Some(object) = value.as_object() else {
        return Load::Corrupt("not a JSON object".into());
    };
    // Wrapped legacy form vs the orchestrator's flat map.
    let failures_value = if object.contains_key("failures") || object.contains_key("version") {
        if object
            .get("version")
            .and_then(|version| version.as_u64())
            .is_some_and(|version| version > 1)
        {
            return Load::Corrupt("written by a newer Atlas".into());
        }
        object.get("failures").cloned().unwrap_or_default()
    } else {
        value.clone()
    };
    let failures: BTreeMap<String, Failure> = match serde_json::from_value(failures_value) {
        Ok(failures) => failures,
        Err(error) => return Load::Corrupt(error.to_string()),
    };
    let mut doc = Document {
        failures: failures
            .into_iter()
            .map(|(key, failure)| (normalize_key(&key), failure))
            .collect(),
    };
    let before = doc.failures.len();
    doc.failures
        .retain(|key, failure| valid_key(key) && failure.message.len() <= 4096);
    if doc.failures.len() != before {
        return Load::Corrupt("contains invalid failure entries".into());
    }
    Load::Document(doc)
}

/// Back a corrupt file up beside the original and report it. On
/// success the path is free for a fresh document; on failure the
/// original stays put and callers must not overwrite it.
fn preserve_corrupt(path: &Path, error: &str) -> Result<PathBuf, String> {
    match crate::persistence::backup_unreadable(path) {
        Ok(backup) => {
            crate::persistence::notice(format!(
                "The failed-import record {} could not be read ({error}). It was kept as {} and failed-import state starts empty, so sections that had failed may need reimporting to prove they work.",
                path.display(),
                backup.display()
            ));
            Ok(backup)
        }
        Err(backup_error) => {
            let message = format!(
                "The failed-import record {} could not be read ({error}) and could not be backed up either ({backup_error}). It was left in place and every section is treated as a failed import until it can be repaired.",
                path.display()
            );
            crate::persistence::notice(message.clone());
            Err(message)
        }
    }
}

/// Read the failures, repairing a corrupt file by backing it up.
/// `Err` means corrupt and unpreservable: fail closed.
fn read_document(path: &Path) -> Result<Document, String> {
    match load(path) {
        Load::Missing => Ok(Document::default()),
        Load::Document(doc) => Ok(doc),
        Load::Corrupt(error) => {
            preserve_corrupt(path, &error)?;
            Ok(Document::default())
        }
    }
}

pub fn failures_for_data(root: &Path) -> BTreeMap<String, Failure> {
    match read_document(&path_for_data(root)) {
        Ok(doc) => doc.failures,
        // Fail closed: an unpreservable corrupt record must not
        // present any section as proven. Callers checking a key use
        // failed_for_data; this map carries a sentinel so aggregate
        // "any failure" checks also trip.
        Err(error) => BTreeMap::from([(
            "corrupt-import-failures".to_owned(),
            Failure {
                message: error,
                failed_at_unix: 0,
            },
        )]),
    }
}

pub fn failed_for_data(root: &Path, key: &str) -> bool {
    match read_document(&path_for_data(root)) {
        Ok(doc) => doc.failures.contains_key(&normalize_key(key)),
        Err(_) => true,
    }
}

pub fn failed_in_state(state_dir: &Path, key: &str) -> bool {
    match read_document(&state_dir.join("import-failures.json")) {
        Ok(doc) => doc.failures.contains_key(&normalize_key(key)),
        Err(_) => true,
    }
}

/// Any of `keys` failed for this dataset (fail-closed on corrupt).
pub fn any_failed_for_data(root: &Path, keys: &[&str]) -> bool {
    match read_document(&path_for_data(root)) {
        Ok(doc) => keys
            .iter()
            .any(|key| doc.failures.contains_key(&normalize_key(key))),
        Err(_) => true,
    }
}

/// Serialise updates in-process and across processes. The lock file
/// is created exclusively and removed on drop; a stale lock from a
/// crashed process is broken after a bounded wait, loudly.
struct UpdateLock {
    path: PathBuf,
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn acquire_lock(state_dir: &Path) -> Result<UpdateLock, String> {
    std::fs::create_dir_all(state_dir).map_err(|e| e.to_string())?;
    let path = state_dir.join(".import-failures.lock");
    let started = Instant::now();
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                let _ = writeln!(file, "{}", std::process::id());
                return Ok(UpdateLock { path });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if started.elapsed() > Duration::from_secs(10) {
                    // A crashed holder must not wedge failure state
                    // forever. Break the stale lock once, loudly.
                    crate::persistence::notice(format!(
                        "Breaking a stale failed-import lock at {} after waiting 10 seconds.",
                        path.display()
                    ));
                    let _ = std::fs::remove_file(&path);
                    // One retry after breaking; if another process
                    // grabbed it first, report instead of spinning.
                    match std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&path)
                    {
                        Ok(mut file) => {
                            let _ = writeln!(file, "{}", std::process::id());
                            return Ok(UpdateLock { path });
                        }
                        Err(error) => {
                            return Err(format!(
                                "Could not lock the failed-import record in {}: {error}",
                                state_dir.display()
                            ));
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => {
                return Err(format!(
                    "Could not lock the failed-import record in {}: {error}",
                    state_dir.display()
                ));
            }
        }
    }
}

static UPDATE_MUTEX: Mutex<()> = Mutex::new(());

fn update(
    state_dir: &Path,
    change: impl FnOnce(&mut BTreeMap<String, Failure>),
) -> Result<(), String> {
    let _guard = UPDATE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let _lock = acquire_lock(state_dir)?;
    let path = state_dir.join("import-failures.json");
    let mut doc = read_document(&path)?;
    change(&mut doc.failures);
    // Flat orchestrator form, never the wrapped legacy form.
    crate::persistence::write_json(&path, &doc.failures).map_err(|error| {
        format!(
            "Could not save the failed-import record {}: {error}",
            path.display()
        )
    })
}

pub fn mark(state_dir: &Path, key: &str, message: &str) -> Result<(), String> {
    let key = normalize_key(key);
    if !valid_key(&key) {
        return Err(format!("Invalid failed-import option key: {key}"));
    }
    let message = message.chars().take(4096).collect::<String>();
    let failure = Failure {
        message,
        failed_at_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    };
    update(state_dir, |failures| {
        failures.insert(key, failure);
    })
}

pub fn clear(state_dir: &Path, keys: impl IntoIterator<Item = String>) -> Result<(), String> {
    let keys: Vec<_> = keys
        .into_iter()
        .map(|key| normalize_key(&key))
        .filter(|key| valid_key(key))
        .collect();
    if keys.is_empty() {
        return Ok(());
    }
    update(state_dir, |failures| {
        for key in &keys {
            failures.remove(key);
            // Also drop the orchestrator's un-normalised form.
            if key == "map-artifact:palette" {
                failures.remove("map-artifact:palette:palette");
            }
            if let Some(rest) = key.strip_prefix("map-artifact:grid:") {
                failures.remove(&format!("map-artifact:grids:{rest}"));
            }
        }
    })
}

/// Exact section/artifact keys whose failure gates a
/// user-facing feature. Split parts gate only their own
/// feature: a failed Statistics import degrades Encyclopedia
/// statistics, it does not close the Encyclopedia. No legacy
/// combined keys exist.
pub fn gate_keys(feature: &str) -> &'static [&'static str] {
    match feature {
        "encyclopedia" => &["encyclopedia-entries"],
        "encyclopedia-images" => &["encyclopedia-images"],
        "encyclopedia-statistics" => &["encyclopedia-statistics"],
        "encyclopedia-acquisition" => &["encyclopedia-acquisition"],
        "encyclopedia-game-reference" => &["encyclopedia-game-reference"],
        "crafting" => &["recipes", "icons"],
        "base-planning" => &["builder-catalogue", "placement-rules", "builder-models"],
        "blueprints" => &["blueprint-rules"],
        "scanner" => &["scanner-rules"],
        "temperature" => &["temperature-rules"],
        "fuel" => &["fuel-power-rules"],
        "commands" => &["command-rules"],
        "food" => &["food-rules"],
        "garden" => &["garden-rules"],
        "renewables" => &["renewable-rules"],
        "alien-arch-links" => &["alien-arch-links"],
        "brine-pools" => &["brine-pools"],
        "events" => &["event-entries"],
        "audio" => &["audio"],
        "aurora-models" => &["aurora-models"],
        "base-models" => &["base-models"],
        "object-models" => &["object-models"],
        "fragment-models" => &["fragment-models"],
        "map" => &[
            "world",
            "item-data",
            "sites",
            "map-artifact:grid:full-1m",
            "map-artifact:mesh:full-1m",
            "map-artifact:palette",
            "map-artifact:mapping:full-1m",
        ],
        "map-textures" | "map-artifacts" => {
            &["map-artifact:palette", "map-artifact:mapping:full-1m"]
        }
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "atlas-import-failures-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn failures_persist_per_state_dir_and_clear_on_success() {
        let root = temp_root("persist");
        let bz = root.join("games/below-zero");
        let sn = root.clone();
        mark(&bz, "fragment-models", "catalog unavailable").unwrap();
        assert!(failed_in_state(&bz, "fragment-models"));
        assert!(!failed_in_state(&sn, "fragment-models"));
        assert!(failed_for_data(&bz.join("data"), "fragment-models"));
        clear(&bz, ["fragment-models".into()]).unwrap();
        assert!(!failed_in_state(&bz, "fragment-models"));
        assert!(mark(&bz, "../escape", "bad").is_err());
        assert!(!failed_in_state(&bz, "../escape"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn flat_legacy_dataset_keeps_failures_inside_the_root() {
        let root = temp_root("flat");
        // Dataset at the root itself: the failure file must not
        // escape to the root's parent.
        mark(&root, "crafting", "boom").unwrap();
        assert!(root.join("import-failures.json").is_file());
        assert!(failed_for_data(&root, "crafting"));
        assert_eq!(state_dir_for_data(&root), root);
        assert_eq!(
            state_dir_for_data(&root.join("data")),
            root,
            "normal <state>/data layout keeps the state dir"
        );
        clear(&state_dir_for_data(&root), ["crafting".into()]).unwrap();
        assert!(!failed_for_data(&root, "crafting"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_record_is_backed_up_loudly_not_silently_reset() {
        let root = temp_root("corrupt");
        let path = root.join("import-failures.json");
        std::fs::write(&path, b"{not json").unwrap();
        // First read preserves the corrupt bytes beside the original
        // and reports through persistence notices.
        assert!(!failed_in_state(&root, "crafting"));
        assert!(!path.exists(), "corrupt original moved aside");
        let backups: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().contains("corrupt-"))
            .collect();
        assert_eq!(backups.len(), 1, "{backups:?}");
        assert_eq!(std::fs::read(&backups[0]).unwrap(), b"{not json");
        assert!(
            crate::persistence::take_notices()
                .iter()
                .any(|n| n.contains("import-failures.json") && n.contains("corrupt-")),
            "corrupt record must be reported, not silent"
        );
        // Updates work again after preservation.
        mark(&root, "crafting", "boom").unwrap();
        assert!(failed_in_state(&root, "crafting"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn newer_version_record_is_preserved_not_overwritten() {
        let root = temp_root("version");
        let path = root.join("import-failures.json");
        std::fs::write(
            &path,
            br#"{"version":99,"failures":{"crafting":{"message":"x","failed_at_unix":1}}}"#,
        )
        .unwrap();
        assert!(!failed_in_state(&root, "crafting"));
        assert!(!path.exists());
        let _ = crate::persistence::take_notices();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn concurrent_marks_do_not_lose_each_other() {
        let root = temp_root("concurrent");
        let mut handles = Vec::new();
        for index in 0..8 {
            let root = root.clone();
            handles.push(std::thread::spawn(move || {
                mark(&root, &format!("section-{index}"), "boom").unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        for index in 0..8 {
            assert!(
                failed_in_state(&root, &format!("section-{index}")),
                "section-{index} mark was lost"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn flat_orchestrator_failures_are_exact_and_clear_per_part() {
        let root = temp_root("flat-exact");
        // The orchestrator's flat form, including its artifact
        // key spellings.
        std::fs::write(
            root.join("import-failures.json"),
            br#"{"blueprint-rules":{"message":"boom","failed_at_unix":1},"map-artifact:grids:full-1m":{"message":"bang","failed_at_unix":2},"map-artifact:palette:palette":{"message":"pop","failed_at_unix":3}}"#,
        )
        .unwrap();
        assert!(failed_in_state(&root, "blueprint-rules"));
        assert!(!failed_in_state(&root, "scanner-rules"));
        assert!(failed_in_state(&root, "map-artifact:grid:full-1m"));
        assert!(failed_in_state(&root, "map-artifact:palette"));
        assert!(any_failed_for_data(&root, gate_keys("blueprints")));
        assert!(!any_failed_for_data(&root, gate_keys("encyclopedia")));
        clear(&root, ["blueprint-rules".into()]).unwrap();
        assert!(!failed_in_state(&root, "blueprint-rules"));
        assert!(failed_in_state(&root, "map-artifact:grid:full-1m"));
        // Written back flat, never wrapped.
        let written = std::fs::read_to_string(root.join("import-failures.json")).unwrap();
        assert!(!written.contains("\"failures\""), "{written}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn gate_keys_cover_every_section() {
        for feature in [
            "encyclopedia",
            "encyclopedia-statistics",
            "encyclopedia-acquisition",
            "encyclopedia-game-reference",
            "crafting",
            "base-planning",
            "blueprints",
            "scanner",
            "temperature",
            "fuel",
            "commands",
            "food",
            "garden",
            "renewables",
            "alien-arch-links",
            "brine-pools",
            "events",
            "audio",
            "aurora-models",
            "base-models",
            "object-models",
            "map",
            "map-textures",
            "map-artifacts",
        ] {
            assert!(!gate_keys(feature).is_empty(), "{feature} has no gate keys");
        }
    }
}
