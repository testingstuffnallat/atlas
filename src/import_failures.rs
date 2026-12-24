//! Persistent per-game failed import options.
//!
//! A graceful optional-section failure still completes the rest of an
//! import, so dataset presence alone cannot prove that option is
//! available. This small state file records the latest failed attempt
//! for each option; a later successful attempt clears it.

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Document {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    failures: BTreeMap<String, Failure>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Failure {
    pub message: String,
    pub failed_at_unix: u64,
}

pub fn path_for_data(root: &Path) -> PathBuf {
    root.parent().unwrap_or(root).join("import-failures.json")
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
}

fn load(path: &Path) -> Document {
    std::fs::metadata(path)
        .ok()
        .filter(|meta| meta.is_file() && meta.len() <= 1024 * 1024)
        .and_then(|_| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Document>(&bytes).ok())
        .map(|mut doc| {
            doc.failures
                .retain(|key, failure| valid_key(key) && failure.message.len() <= 4096);
            doc
        })
        .unwrap_or_default()
}

pub fn failures_for_data(root: &Path) -> BTreeMap<String, Failure> {
    load(&path_for_data(root)).failures
}

pub fn failed_for_data(root: &Path, key: &str) -> bool {
    failures_for_data(root).contains_key(key)
}

pub fn failed_in_state(state_dir: &Path, key: &str) -> bool {
    load(&state_dir.join("import-failures.json"))
        .failures
        .contains_key(key)
}

fn update(path: &Path, change: impl FnOnce(&mut BTreeMap<String, Failure>)) {
    let mut doc = load(path);
    change(&mut doc.failures);
    doc.version = 1;
    crate::persistence::save(path, &doc);
}

pub fn mark(state_dir: &Path, key: &str, message: &str) {
    if !valid_key(key) {
        return;
    }
    let message = message.chars().take(4096).collect::<String>();
    update(&state_dir.join("import-failures.json"), |failures| {
        failures.insert(
            key.to_owned(),
            Failure {
                message,
                failed_at_unix: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            },
        );
    });
}

pub fn clear(state_dir: &Path, keys: impl IntoIterator<Item = String>) {
    let keys: Vec<_> = keys.into_iter().filter(|key| valid_key(key)).collect();
    if keys.is_empty() {
        return;
    }
    update(&state_dir.join("import-failures.json"), |failures| {
        for key in keys {
            failures.remove(&key);
        }
    });
}

pub fn clear_for_data(root: &Path, key: &str) {
    if let Some(parent) = root.parent() {
        clear(parent, [key.to_owned()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_persist_per_state_dir_and_clear_on_success() {
        let root =
            std::env::temp_dir().join(format!("atlas-import-failures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bz = root.join("games/below-zero");
        let sn = root.clone();
        mark(&bz, "fragment-models", "catalog unavailable");
        assert!(failed_in_state(&bz, "fragment-models"));
        assert!(!failed_in_state(&sn, "fragment-models"));
        assert!(failed_for_data(&bz.join("data"), "fragment-models"));
        clear(&bz, ["fragment-models".into()]);
        assert!(!failed_in_state(&bz, "fragment-models"));
        mark(&bz, "../escape", "bad");
        assert!(!failed_in_state(&bz, "../escape"));
        let _ = std::fs::remove_dir_all(root);
    }
}
