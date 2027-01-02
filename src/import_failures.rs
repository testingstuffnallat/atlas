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
//! A corrupt file is never silently reset: read-only getters are
//! side-effect free (no backup, no notice, no rewrite) and fail
//! closed, so a per-frame check cannot spam notices or move files.
//! The next update backs the corrupt file up beside the original
//! and reports it; until that backup succeeds updates refuse to
//! overwrite it. Getter results are cached by file stamp. Concurrent updates (two game lanes, a delete beside
//! an import, a second Atlas process) serialise on a lock file so a
//! mark and a clear cannot lose each other's change.

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

/// Sentinel key carried by [`failures_for_data`] when the record is
/// corrupt: aggregate and per-feature checks must fail closed.
pub const CORRUPT_KEY: &str = "corrupt-import-failures";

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
            .map(|(key, mut failure)| {
                failure.message = crate::common::concise_failure_message(&failure.message);
                (normalize_key(&key), failure)
            })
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

/// Identity of the file a cached parse came from. A replaced file
/// with the same length and timestamps but a different inode (unix)
/// still misses the cache; updates also invalidate explicitly.
#[derive(Clone, PartialEq, Eq)]
enum Stamp {
    Missing,
    Present {
        len: u64,
        modified: Option<SystemTime>,
        created: Option<SystemTime>,
        inode: u64,
        device: u64,
    },
    Unreadable(String),
}

fn stamp(path: &Path) -> Stamp {
    match std::fs::metadata(path) {
        Ok(metadata) => {
            #[cfg(unix)]
            let (inode, device) = {
                use std::os::unix::fs::MetadataExt;
                (metadata.ino(), metadata.dev())
            };
            #[cfg(not(unix))]
            let (inode, device) = (0, 0);
            Stamp::Present {
                len: metadata.len(),
                modified: metadata.modified().ok(),
                created: metadata.created().ok(),
                inode,
                device,
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Stamp::Missing,
        Err(error) => Stamp::Unreadable(error.to_string()),
    }
}

type DocumentCache = HashMap<PathBuf, (Stamp, Result<Document, String>)>;

static CACHE: Mutex<Option<DocumentCache>> = Mutex::new(None);

fn invalidate_cache(path: &Path) {
    if let Some(cache) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        cache.remove(path);
    }
}

/// Side-effect-free read for getters: parse (cached by stamp) and
/// fail closed on corruption, without backing up, reporting or
/// rewriting anything. Repair happens on the update path only.
fn read_document_cached(path: &Path) -> Result<Document, String> {
    let stamp = stamp(path);
    {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_stamp, result)) = cache.as_ref().and_then(|cache| cache.get(path))
            && *cached_stamp == stamp
        {
            return result.clone();
        }
    }
    let result = match load(path) {
        Load::Missing => Ok(Document::default()),
        Load::Document(doc) => Ok(doc),
        Load::Corrupt(error) => Err(format!(
            "The failed-import record {} could not be read ({error}). Every section is treated as a failed import until it is repaired by a later import.",
            path.display()
        )),
    };
    // Only cache when the file did not change under the parse.
    if self::stamp(path) == stamp {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let cache = cache.get_or_insert_with(HashMap::new);
        if cache.len() >= 16 && !cache.contains_key(path) {
            cache.clear();
        }
        cache.insert(path.to_path_buf(), (stamp, result.clone()));
    }
    result
}

/// Read the failures for an update, repairing a corrupt file by
/// backing it up. `Err` means corrupt and unpreservable: fail closed.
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
    match read_document_cached(&path_for_data(root)) {
        Ok(doc) => doc.failures,
        // Fail closed: an unpreservable corrupt record must not
        // present any section as proven. Callers checking a key use
        // failed_for_data; this map carries a sentinel so aggregate
        // "any failure" checks also trip.
        Err(error) => BTreeMap::from([(
            CORRUPT_KEY.to_owned(),
            Failure {
                message: error,
                failed_at_unix: 0,
            },
        )]),
    }
}

pub fn failed_for_data(root: &Path, key: &str) -> bool {
    match read_document_cached(&path_for_data(root)) {
        Ok(doc) => doc.failures.contains_key(&normalize_key(key)),
        Err(_) => true,
    }
}

pub fn failed_in_state(state_dir: &Path, key: &str) -> bool {
    match read_document_cached(&state_dir.join("import-failures.json")) {
        Ok(doc) => doc.failures.contains_key(&normalize_key(key)),
        Err(_) => true,
    }
}

/// Any of `keys` failed for this dataset (fail-closed on corrupt).
pub fn any_failed_for_data(root: &Path, keys: &[&str]) -> bool {
    match read_document_cached(&path_for_data(root)) {
        Ok(doc) => keys
            .iter()
            .any(|key| doc.failures.contains_key(&normalize_key(key))),
        Err(_) => true,
    }
}

/// Serialise updates in-process and across processes. The lock file
/// is created exclusively with a unique token and removed on drop
/// only if it still carries that token, so a holder can never
/// delete another process's lock. A stale lock from a crashed
/// process is broken only when its contents and timestamp stayed
/// unchanged for the whole wait, claimed by renaming it aside and
/// verifying the token before deleting it.
struct UpdateLock {
    path: PathBuf,
    token: String,
}

fn lock_token() -> String {
    let random = crate::common::random_hex(16).unwrap_or_else(|_| {
        format!(
            "{}",
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )
    });
    format!("{}-{random}", std::process::id())
}

fn create_lock(path: &Path) -> std::io::Result<UpdateLock> {
    let token = lock_token();
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    writeln!(file, "{token}")?;
    file.sync_all()?;
    Ok(UpdateLock {
        path: path.to_path_buf(),
        token,
    })
}

fn read_lock(path: &Path) -> Option<(String, Option<SystemTime>)> {
    use std::io::Read;
    let modified = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(4096)
        .read_to_end(&mut bytes)
        .ok()?;
    Some((String::from_utf8_lossy(&bytes).trim().to_owned(), modified))
}

/// Atomically claim the lock file by renaming it aside, then delete
/// it only if it carries `expected`. A different token is renamed
/// back untouched. Returns whether the expected lock was removed.
fn claim_lock_file(path: &Path, expected: &str) -> bool {
    let claimed = path.with_file_name(format!(".import-failures.lock.claim-{}", lock_token()));
    if std::fs::rename(path, &claimed).is_err() {
        return false;
    }
    let owned = read_lock(&claimed).is_some_and(|(token, _)| token == expected);
    if owned {
        let _ = std::fs::remove_file(&claimed);
        true
    } else {
        // Not ours: put it back if the slot is still free.
        if std::fs::symlink_metadata(path).is_err() && std::fs::rename(&claimed, path).is_err() {
            crate::persistence::notice(format!(
                "A failed-import lock was left at {} after an ownership check; it may need removing manually if imports report locking errors.",
                claimed.display()
            ));
        }
        false
    }
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        claim_lock_file(&self.path, &self.token);
    }
}

/// A lock may be broken only when it demonstrably did not change
/// during the wait and its timestamp is at least as old as the wait.
fn stale_breakable(
    first: &(String, Option<SystemTime>),
    current: &(String, Option<SystemTime>),
    waited: Duration,
    now: SystemTime,
) -> bool {
    first == current
        && waited >= Duration::from_secs(10)
        && current
            .1
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= Duration::from_secs(10))
}

fn acquire_lock(state_dir: &Path) -> Result<UpdateLock, String> {
    std::fs::create_dir_all(state_dir).map_err(|e| e.to_string())?;
    let path = state_dir.join(".import-failures.lock");
    let started = Instant::now();
    let mut observed: Option<((String, Option<SystemTime>), Instant)> = None;
    loop {
        match create_lock(&path) {
            Ok(lock) => return Ok(lock),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let current = read_lock(&path);
                match (&observed, &current) {
                    (Some((first, since)), Some(current))
                        if stale_breakable(first, current, since.elapsed(), SystemTime::now()) =>
                    {
                        // Crashed holder: claim by rename and verify
                        // the token before deleting, loudly. One
                        // retry; if another process grabbed it
                        // first, report instead of spinning.
                        if claim_lock_file(&path, &current.0) {
                            crate::persistence::notice(format!(
                                "Broke a stale failed-import lock at {} after it stayed unchanged for 10 seconds.",
                                path.display()
                            ));
                            return create_lock(&path).map_err(|error| {
                                format!(
                                    "Could not lock the failed-import record in {}: {error}",
                                    state_dir.display()
                                )
                            });
                        }
                        observed = None;
                    }
                    (Some((first, _)), Some(current)) if first != current => {
                        // A live holder replaced it: restart the
                        // stale observation, never break theirs.
                        observed = Some((current.clone(), Instant::now()));
                    }
                    (None, Some(current)) => {
                        observed = Some((current.clone(), Instant::now()));
                    }
                    _ => {}
                }
                if started.elapsed() > Duration::from_secs(30) {
                    return Err(format!(
                        "Could not lock the failed-import record in {}: another Atlas process is holding {}",
                        state_dir.display(),
                        path.display()
                    ));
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
    let result = crate::persistence::write_json(&path, &doc.failures).map_err(|error| {
        format!(
            "Could not save the failed-import record {}: {error}",
            path.display()
        )
    });
    // The stamp may not distinguish a same-size rewrite within one
    // timestamp tick; never serve the pre-update parse afterwards.
    invalidate_cache(&path);
    result
}

pub fn mark(state_dir: &Path, key: &str, message: &str) -> Result<(), String> {
    let key = normalize_key(key);
    if !valid_key(&key) {
        return Err(format!("Invalid failed-import option key: {key}"));
    }
    let message = crate::common::concise_failure_message(message);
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

/// Whether `feature` is gated by a failures map from
/// [`failures_for_data`]. A corrupt record (the sentinel key) gates
/// every feature explicitly, including map overlays that check the
/// map directly instead of calling [`any_failed_for_data`].
pub fn feature_failed(failures: &BTreeMap<String, Failure>, feature: &str) -> bool {
    failures.contains_key(CORRUPT_KEY)
        || gate_keys(feature)
            .iter()
            .any(|key| failures.contains_key(*key))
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
        "lifepod" => &["lifepod"],
        "aurora-shape" => &["aurora-shape"],
        "aurora-hazards" => &["aurora-hazards"],
        "sea-treader" => &["sea-treader"],
        "vehicle-bay" => &["vehicle-bay"],
        "events" => &["event-entries"],
        "audio" => &["audio"],
        "aurora-models" => &["aurora-models"],
        "base-models" => &["base-models"],
        "object-models" => &["object-models"],
        "fragment-models" => &["fragment-models"],
        "sites" => &["sites", "world", "item-data"],
        "progression" => &["event-entries"],
        "map3d" => &[
            "world",
            "item-data",
            "map-artifact:mesh:full-1m",
            "map-artifact:palette",
            "map-artifact:mapping:full-1m",
        ],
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
    fn corrupt_record_getters_fail_closed_without_side_effects() {
        let root = temp_root("corrupt");
        let path = root.join("import-failures.json");
        std::fs::write(&path, b"{not json").unwrap();
        let _ = crate::persistence::take_notices();
        // Per-frame getters: fail closed for every feature (map
        // overlays included), but never move the file or spam
        // notices, however often they run.
        for _ in 0..10 {
            assert!(failed_in_state(&root, "crafting"));
            assert!(any_failed_for_data(&root, gate_keys("map")));
            let failures = failures_for_data(&root);
            assert!(feature_failed(&failures, "map"));
            assert!(feature_failed(&failures, "aurora-models"));
            assert!(feature_failed(&failures, "map-textures"));
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"{not json");
        assert!(
            crate::persistence::take_notices()
                .iter()
                .all(|n| !n.contains("import-failures.json")),
            "getters must not report per frame"
        );
        // The next update preserves the corrupt bytes beside the
        // original and reports through persistence notices.
        mark(&root, "crafting", "boom").unwrap();
        let backups: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().contains(".corrupt-"))
            })
            .collect();
        assert_eq!(backups.len(), 1, "{backups:?}");
        assert_eq!(std::fs::read(&backups[0]).unwrap(), b"{not json");
        assert!(
            crate::persistence::take_notices()
                .iter()
                .any(|n| n.contains("import-failures.json") && n.contains("corrupt-")),
            "corrupt record must be reported, not silent"
        );
        assert!(failed_in_state(&root, "crafting"));
        assert!(!failed_in_state(&root, "audio"));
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
        // Getter fails closed and leaves the newer file in place.
        assert!(failed_in_state(&root, "crafting"));
        assert!(path.exists());
        // Update backs it up instead of overwriting it.
        mark(&root, "audio", "boom").unwrap();
        assert!(failed_in_state(&root, "audio"));
        assert!(!failed_in_state(&root, "crafting"));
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
    fn lock_drop_removes_only_its_own_token() {
        let root = temp_root("lock-token");
        let lock = acquire_lock(&root).unwrap();
        let path = root.join(".import-failures.lock");
        assert!(path.exists());
        // Another holder's lock replaces ours: drop must not delete it.
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "other-holder\n").unwrap();
        drop(lock);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "other-holder\n");
        // Stale decision needs unchanged contents and an old stamp.
        let now = SystemTime::now();
        let old = ("tok".to_owned(), Some(now - Duration::from_secs(20)));
        assert!(stale_breakable(&old, &old, Duration::from_secs(10), now));
        let changed = ("other".to_owned(), old.1);
        assert!(!stale_breakable(
            &old,
            &changed,
            Duration::from_secs(10),
            now
        ));
        let fresh = ("tok".to_owned(), Some(now));
        assert!(!stale_breakable(
            &fresh,
            &fresh,
            Duration::from_secs(10),
            now
        ));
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
            "map3d",
            "sites",
            "progression",
            "map-textures",
            "map-artifacts",
        ] {
            assert!(!gate_keys(feature).is_empty(), "{feature} has no gate keys");
        }
    }
}
