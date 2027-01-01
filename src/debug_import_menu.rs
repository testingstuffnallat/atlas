//! Settings → Debug → Show Debug Import Menu: one row per import
//! script (shared intermediates first, then section scripts grouped
//! by their section group, then map artifact scripts), with the
//! script's actual state and size, an Import/Reimport action that
//! runs exactly that script through the normal import queue, and a
//! Delete action that removes exactly that script's output.
//!
//! Per-script status comes from `import-script-status.json` in the
//! game state directory (written by the importer; contract
//! `{format_version: 1, scripts: {id: {state, bytes, files,
//! completed_unix, duration_seconds, message, stale_reason,
//! code_fingerprint, ...}}}`). When an entry is absent the state is
//! derived from the section status engine, the artifact statuses
//! and the intermediate scratch tree. Measured absence always wins
//! over a status entry claiming the data is imported, and a code
//! fingerprint mismatch against the registry reads as Stale.
//!
//! Deleting a script whose output other scripts were built from
//! leaves a mixed state: the row carries a gold Mixed State tag,
//! and the delete marks every transitive dependent Stale in the
//! status file.

use crate::ui_polish::HoverTextOnce as _;
use eframe::egui;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// Group holding the 15 shared intermediate scripts, always first.
pub(crate) const SHARED_GROUP: &str = "Shared Dependencies";
/// Group holding the map artifact scripts, after the section groups.
pub(crate) const ARTIFACT_GROUP: &str = "Map Artifacts";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScriptState {
    Imported,
    NotImported,
    Stale,
    Partial,
    FailedImport,
}

impl ScriptState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Imported => "Imported",
            Self::NotImported => "Not Imported",
            Self::Stale => "Stale",
            Self::Partial => "Partial",
            Self::FailedImport => "Failed Import",
        }
    }
    fn color(self) -> egui::Color32 {
        match self {
            Self::Imported => crate::ui_polish::GREEN(),
            Self::Stale | Self::Partial => crate::ui_polish::GOLD(),
            Self::FailedImport => crate::ui_polish::RED(),
            Self::NotImported => crate::ui_polish::MUTED(),
        }
    }
    /// Parse a status-file state string leniently: the importer
    /// owns the vocabulary, so synonyms and separator variants all
    /// map onto the five states the menu shows.
    fn parse(raw: &str) -> Option<Self> {
        let normalised = raw.trim().to_ascii_lowercase().replace('_', "-");
        Some(match normalised.as_str() {
            "imported" | "complete" | "completed" | "published" | "ready" | "done" | "ok"
            | "success" | "succeeded" => Self::Imported,
            "not-imported" | "missing" | "absent" | "deleted" | "none" | "never-imported" => {
                Self::NotImported
            }
            "stale" | "out-of-date" | "outdated" => Self::Stale,
            // A cancelled run leaves whatever was there before:
            // Partial when data is present, reconciled to Not
            // Imported when nothing is.
            "partial" | "incomplete" | "cancelled" => Self::Partial,
            "failed" | "failed-import" | "dependency-failed" | "failure" | "error" => {
                Self::FailedImport
            }
            _ => return None,
        })
    }
}

/// How rows order inside each group. Groups themselves always keep
/// their fixed order (Shared Dependencies, section groups in
/// registry order, Map Artifacts).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Sort {
    /// Registry order, the order scripts are declared in.
    #[default]
    Section,
    /// Largest actual size first, registry order breaking ties.
    Size,
}

/// The default artifact a map artifact script imports and deletes:
/// the palette, the Full Terrain 1 m grid (Small Caves lives in
/// that grid), mesh and mapping, and the Full Terrain 1 m Mesh
/// Depth pair. Exact: no prerequisite or dependent expansion.
pub(crate) fn default_artifact_ref(
    script_id: &str,
) -> Option<atlas_core::map_artifacts::ArtifactRef> {
    use atlas_core::map_artifacts::{ArtifactRef, DEFAULT_GRID_ID, DEFAULT_MESH_ID};
    Some(match script_id {
        "extract_palette" => ArtifactRef::palette(),
        "build_grid" | "build_small_caves" => ArtifactRef::grid(DEFAULT_GRID_ID),
        "build_mesh" => ArtifactRef::mesh(DEFAULT_MESH_ID),
        "sample_mapping" => ArtifactRef::mapping(DEFAULT_MESH_ID),
        "build_mesh_depth" => ArtifactRef::mesh_depth(DEFAULT_MESH_ID, DEFAULT_GRID_ID),
        _ => return None,
    })
}

fn script(script_id: &str) -> Option<&'static crate::import_registry::Script> {
    crate::import_registry::registry()
        .scripts
        .iter()
        .find(|script| script.id == script_id)
}

/// Scripts built directly from this script's output. Intermediate
/// edges come from script inputs, section edges from the registry
/// `requires` closure's direct links, and artifact edges from the
/// artifact dependency shape (palette/mesh feed the mapping,
/// mesh/grid feed Mesh Depth, the grid carries Small Caves).
/// Deleting Small Caves deletes the default grid, so the grid
/// script and Mesh Depth are its dependents too.
pub(crate) fn direct_dependents(script_id: &str) -> Vec<String> {
    let registry = crate::import_registry::registry();
    let Some(source) = script(script_id) else {
        return Vec::new();
    };
    let mut dependents: Vec<String> = Vec::new();
    let push = |id: &str, dependents: &mut Vec<String>| {
        if id != script_id && !dependents.iter().any(|existing| existing == id) {
            dependents.push(id.to_owned());
        }
    };
    if let Some(intermediate) = &source.intermediate {
        for candidate in &registry.scripts {
            if candidate.inputs.iter().any(|input| input == intermediate) {
                push(&candidate.id, &mut dependents);
            }
        }
    }
    if let Some(section_key) = &source.section {
        for part in &registry.sections {
            if part.requires.iter().any(|required| required == section_key) {
                push(&part.script, &mut dependents);
            }
        }
    }
    let artifact_dependents: &[&str] = match script_id {
        "extract_palette" => &["sample_mapping"],
        "build_mesh" => &["sample_mapping", "build_mesh_depth"],
        "build_grid" => &["build_small_caves", "build_mesh_depth"],
        "build_small_caves" => &["build_grid", "build_mesh_depth"],
        _ => &[],
    };
    for dependent in artifact_dependents {
        push(dependent, &mut dependents);
    }
    // Registry order, so warning tooltips and stale marking are
    // deterministic however the edges were discovered.
    dependents.sort_by_key(|id| {
        registry
            .scripts
            .iter()
            .position(|candidate| &candidate.id == id)
            .unwrap_or(usize::MAX)
    });
    dependents
}

/// Every script transitively built from this script's output, in
/// registry order, excluding the script itself.
pub(crate) fn dependents(script_id: &str) -> Vec<String> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue = direct_dependents(script_id);
    while let Some(current) = queue.pop() {
        if current == script_id || !seen.insert(current.clone()) {
            continue;
        }
        queue.extend(direct_dependents(&current));
    }
    crate::import_registry::registry()
        .scripts
        .iter()
        .filter(|candidate| seen.contains(&candidate.id))
        .map(|candidate| candidate.id.clone())
        .collect()
}

/// `import-script-status.json` in the game state directory: the
/// same directory the import failure record lives in, derived from
/// the dataset folder so legacy flat datasets keep it inside.
pub(crate) fn status_file_path(state_dir: &Path) -> PathBuf {
    state_dir.join("import-script-status.json")
}

pub(crate) fn status_file_for_data(data: &Path) -> PathBuf {
    status_file_path(&crate::import_failures::state_dir_for_data(data))
}

/// The status document, preserving unknown fields. A missing file
/// is an empty document; a corrupt one is reported and treated as
/// empty for display, but never overwritten by a delete update
/// (see [`mark_deleted`]).
fn load_status_document(path: &Path) -> Result<serde_json::Value, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(serde_json::json!({"format_version": 1, "scripts": {}}));
        }
        Err(error) => return Err(format!("Could not read {}: {error}", path.display())),
    };
    let document: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{} is not valid JSON: {error}", path.display()))?;
    if !document.is_object() {
        return Err(format!("{} is not a status object.", path.display()));
    }
    Ok(document)
}

fn status_entries(document: &serde_json::Value) -> BTreeMap<String, serde_json::Value> {
    document
        .get("scripts")
        .and_then(serde_json::Value::as_object)
        .map(|scripts| {
            scripts
                .iter()
                .map(|(id, entry)| (id.clone(), entry.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// Record a delete in the status file, atomically: the deleted
/// script becomes not-imported and every transitive dependent
/// becomes stale with the reason. Unknown top-level and per-script
/// fields are preserved. A corrupt existing file is an error and
/// is left untouched.
pub(crate) fn mark_deleted(state_dir: &Path, script_id: &str) -> Result<Vec<String>, String> {
    let path = status_file_path(state_dir);
    let mut document = load_status_document(&path)?;
    let dependents = dependents(script_id);
    {
        let object = document
            .as_object_mut()
            .expect("status document is an object");
        object
            .entry("format_version".to_owned())
            .or_insert_with(|| serde_json::json!(1));
        let scripts = object
            .entry("scripts".to_owned())
            .or_insert_with(|| serde_json::json!({}));
        if !scripts.is_object() {
            *scripts = serde_json::json!({});
        }
        let scripts = scripts.as_object_mut().expect("scripts is an object");
        let entry = scripts
            .entry(script_id.to_owned())
            .or_insert_with(|| serde_json::json!({}));
        if !entry.is_object() {
            *entry = serde_json::json!({});
        }
        let entry = entry.as_object_mut().expect("entry is an object");
        entry.insert("state".into(), serde_json::json!("not-imported"));
        entry.insert("bytes".into(), serde_json::json!(0));
        entry.insert("files".into(), serde_json::json!(0));
        entry.insert(
            "message".into(),
            serde_json::json!("Deleted from the Debug Import Menu."),
        );
        entry.remove("stale_reason");
        entry.remove("completed_unix");
        entry.remove("duration_seconds");
        for dependent in &dependents {
            let entry = scripts
                .entry(dependent.clone())
                .or_insert_with(|| serde_json::json!({}));
            if !entry.is_object() {
                *entry = serde_json::json!({});
            }
            let entry = entry.as_object_mut().expect("entry is an object");
            // A dependent that was never imported stays
            // not-imported; anything with recorded output is now
            // built from deleted data.
            let recorded = entry
                .get("state")
                .and_then(serde_json::Value::as_str)
                .and_then(ScriptState::parse);
            if recorded != Some(ScriptState::NotImported) {
                entry.insert("state".into(), serde_json::json!("stale"));
                entry.insert(
                    "stale_reason".into(),
                    serde_json::json!(format!(
                        "Dependency deleted from the Debug Import Menu: {script_id}."
                    )),
                );
            }
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
    }
    crate::persistence::write_json(&path, &document)
        .map_err(|error| format!("Could not save {}: {error}", path.display()))?;
    Ok(dependents)
}

/// What the disk says about one script, used when the status file
/// has no entry and to reconcile an entry against reality.
#[derive(Clone, Copy, Debug, Default)]
struct Fallback {
    state: Option<ScriptState>,
    bytes: u64,
    files: Option<u64>,
    /// Something is actually on disk for this script.
    present: bool,
    /// The fallback state is a verified status (section or
    /// artifact engine), not merely presence on disk. Only an
    /// authoritative non-Imported state overrides an entry
    /// claiming Imported; an intermediate's present-but-unverified
    /// Partial must not demote a verified entry.
    authoritative: bool,
}

/// Derive one row's state and actual size from its status entry
/// and the disk fallback. Rules, in order: a code fingerprint
/// mismatch, a missing entry fingerprint on present data, or a
/// recorded stale reason makes imported data Stale; an
/// authoritative non-Imported fallback overrides an entry
/// claiming Imported; measured absence overrides an entry
/// claiming imported data; with no entry the fallback decides.
fn derive(
    script: &crate::import_registry::Script,
    entry: Option<&serde_json::Value>,
    fallback: Fallback,
) -> (ScriptState, u64, Option<u64>) {
    let entry_state = entry
        .and_then(|entry| entry.get("state"))
        .and_then(serde_json::Value::as_str)
        .and_then(ScriptState::parse);
    let entry_bytes = entry
        .and_then(|entry| entry.get("bytes"))
        .and_then(serde_json::Value::as_u64);
    let entry_files = entry
        .and_then(|entry| entry.get("files"))
        .and_then(serde_json::Value::as_u64);
    // Actual bytes: the measured size when there is one, else the
    // size the importer recorded.
    let bytes = if fallback.bytes > 0 {
        fallback.bytes
    } else {
        entry_bytes.unwrap_or(0)
    };
    let files = fallback.files.or(entry_files);
    let Some(mut state) = entry_state else {
        return (
            fallback.state.unwrap_or(ScriptState::NotImported),
            bytes,
            files,
        );
    };
    if matches!(state, ScriptState::Imported | ScriptState::Partial) {
        let recorded_fingerprint = entry
            .and_then(|entry| entry.get("code_fingerprint"))
            .and_then(serde_json::Value::as_str)
            .filter(|recorded| !recorded.is_empty());
        // Present data with no recorded fingerprint (or a
        // mismatched one) is unverifiable: Stale, never Imported.
        let fingerprint_unverified = (fallback.present || bytes > 0)
            && recorded_fingerprint != Some(script.code_fingerprint.as_str());
        let stale_reason = entry
            .and_then(|entry| entry.get("stale_reason"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|reason| !reason.trim().is_empty());
        if fingerprint_unverified || stale_reason {
            state = ScriptState::Stale;
        }
    }
    if state == ScriptState::Imported
        && fallback.authoritative
        && let Some(fallback_state) = fallback.state
        && fallback_state != ScriptState::Imported
    {
        // The section/artifact engine verified this data is not
        // current; a status entry claiming Imported must not
        // override it.
        state = fallback_state;
    }
    if !fallback.present && fallback.state == Some(ScriptState::NotImported) {
        // The output is gone (deleted here or elsewhere); a status
        // entry claiming otherwise must not resurrect it.
        return (ScriptState::NotImported, 0, Some(0));
    }
    if state == ScriptState::Stale && !fallback.present && bytes == 0 {
        // Marked stale before it was ever imported: nothing on
        // disk reads as Not Imported, not Stale.
        return (ScriptState::NotImported, 0, files);
    }
    (state, bytes, files)
}

#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub(crate) script_id: String,
    pub(crate) label: String,
    pub(crate) group: String,
    /// Import Data names that reach this row (checkbox and card
    /// labels from the registry), so searching the name shown in
    /// Import Data finds the script behind it.
    pub(crate) aliases: Vec<String>,
    pub(crate) section_key: Option<String>,
    pub(crate) intermediate_id: Option<String>,
    pub(crate) artifact: Option<atlas_core::map_artifacts::ArtifactRef>,
    pub(crate) state: ScriptState,
    pub(crate) bytes: u64,
    pub(crate) files: Option<u64>,
    pub(crate) message: Option<String>,
    pub(crate) dependents: Vec<String>,
    /// Registry declaration order, the Section sort key.
    order: usize,
}

impl Row {
    fn import_label(&self) -> &'static str {
        if self.state == ScriptState::NotImported && self.bytes == 0 {
            "Import"
        } else {
            "Reimport"
        }
    }
    fn deletable(&self) -> bool {
        self.state != ScriptState::NotImported || self.bytes > 0
    }
}

/// Title Case card name for a Basic card id (`base-planning`
/// reads Base Planning, as the card itself is titled).
fn card_title(card_id: &str) -> String {
    card_id
        .split('-')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Import Data aliases for one section: every registry checkbox
/// naming it and every Basic card naming it. The Map checkboxes
/// sit inside the Map Features card in Import Data, so that card
/// name reaches their sections too.
fn section_aliases(section_key: &str) -> Vec<String> {
    let registry = crate::import_registry::registry();
    let mut aliases: Vec<String> = Vec::new();
    let mut push = |alias: String| {
        if !aliases.contains(&alias) {
            aliases.push(alias);
        }
    };
    for checkbox in &registry.checkboxes {
        if checkbox.sections.iter().any(|key| key == section_key) {
            push(checkbox.label.clone());
            push(checkbox.id.clone());
            if checkbox.id.starts_with("map-") {
                push("Map Features".into());
            }
        }
    }
    for (card, sections) in &registry.basic_cards {
        if sections.iter().any(|key| key == section_key) {
            push(card_title(card));
            push(card.clone());
        }
    }
    aliases
}

/// Import Data aliases for one map artifact script, from the
/// registry checkboxes naming its default artifact.
fn artifact_aliases(artifact: &atlas_core::map_artifacts::ArtifactRef) -> Vec<String> {
    let registry = crate::import_registry::registry();
    let mut aliases: Vec<String> = Vec::new();
    for checkbox in &registry.checkboxes {
        let named = checkbox.artifacts.iter().any(|entry| {
            // Registry artifact kinds spell the grid kind `grids`.
            let kind = if entry.kind == "grids" {
                "grid"
            } else {
                entry.kind.as_str()
            };
            kind == artifact.kind.as_str()
                && entry.id == artifact.id
                && entry.grid_id == artifact.grid_id
        });
        if named {
            for alias in [checkbox.label.clone(), checkbox.id.clone()] {
                if !aliases.contains(&alias) {
                    aliases.push(alias);
                }
            }
            if checkbox.id.starts_with("map-") && !aliases.iter().any(|a| a == "Map Features") {
                aliases.push("Map Features".into());
            }
        }
    }
    aliases
}

/// Search normalisation: case and separator variants read alike,
/// so `item-data`, `item_data` and `Item Data` are one query.
fn normalise_search(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|ch| if ch == '_' || ch == '-' { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// One row matches when every query term appears in its label,
/// script id, section or intermediate key, group or Import Data
/// aliases. An empty query matches every row.
fn row_matches(row: &Row, query: &str) -> bool {
    let query = normalise_search(query);
    if query.is_empty() {
        return true;
    }
    let mut haystack = vec![row.label.clone(), row.script_id.clone(), row.group.clone()];
    if let Some(key) = &row.section_key {
        haystack.push(key.clone());
    }
    if let Some(id) = &row.intermediate_id {
        haystack.push(id.clone());
    }
    haystack.extend(row.aliases.iter().cloned());
    let haystack = normalise_search(&haystack.join(" "));
    query.split_whitespace().all(|term| haystack.contains(term))
}

/// Group names in display order for one game: Shared Dependencies,
/// the section groups in registry order, then Map Artifacts.
fn group_order(game: atlas_core::Game) -> Vec<String> {
    let mut groups = vec![SHARED_GROUP.to_owned()];
    for part in crate::data_manager::parts_for(game) {
        if !groups.contains(&part.group) {
            groups.push(part.group.clone());
        }
    }
    groups.push(ARTIFACT_GROUP.to_owned());
    groups
}

/// Rows sorted for display: groups in their fixed order; inside a
/// group, registry order for Section sort and largest actual size
/// first (registry order breaking ties) for Size sort.
fn sorted_rows(rows: &[Row], groups: &[String], sort: Sort) -> Vec<(String, Vec<Row>)> {
    groups
        .iter()
        .filter_map(|group| {
            let mut group_rows: Vec<Row> = rows
                .iter()
                .filter(|row| &row.group == group)
                .cloned()
                .collect();
            if group_rows.is_empty() {
                return None;
            }
            match sort {
                Sort::Section => group_rows.sort_by_key(|row| row.order),
                Sort::Size => group_rows
                    .sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.order.cmp(&b.order))),
            }
            Some((group.clone(), group_rows))
        })
        .collect()
}

struct Snapshot {
    rows: Vec<Row>,
    groups: Vec<String>,
    total_bytes: u64,
    status_stamp: (u64, u128),
    refreshing: bool,
    message: Option<String>,
}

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

/// Small Caves output inside the default grid folder: the
/// small-cave rasters the grid artifact owns.
fn small_caves_fallback(root: &Path) -> Fallback {
    let dir =
        atlas_core::map_artifacts::ArtifactRef::grid(atlas_core::map_artifacts::DEFAULT_GRID_ID)
            .dir(root);
    let mut files = 0u64;
    let mut bytes = 0u64;
    for name in atlas_core::map_artifacts::GRID_FILES {
        if name.starts_with("small-cave") {
            let (count, size) = crate::import_registry::tree_size(&dir.join(name));
            files += count;
            bytes += size;
        }
    }
    Fallback {
        state: Some(if files > 0 {
            ScriptState::Imported
        } else {
            ScriptState::NotImported
        }),
        bytes,
        files: Some(files),
        present: files > 0,
        authoritative: true,
    }
}

fn build_snapshot(
    game: atlas_core::Game,
    root: &Path,
    scratch: &Path,
    state_dir: &Path,
) -> Snapshot {
    let registry = crate::import_registry::registry();
    let status_path = status_file_path(state_dir);
    let (entries, mut message) = match load_status_document(&status_path) {
        Ok(document) => (status_entries(&document), None),
        Err(error) => (BTreeMap::new(), Some(error)),
    };
    let section_statuses = crate::data_manager::section_statuses_cached(game, root);
    let (artifact_statuses, refreshing) = atlas_core::map_artifacts::statuses_cached(game, root);
    let supported_sections: BTreeSet<&str> = crate::data_manager::parts_for(game)
        .iter()
        .map(|part| part.key.as_str())
        .collect();
    let mut rows = Vec::new();
    for (order, script) in registry.scripts.iter().enumerate() {
        let (group, label, section_key, intermediate_id, artifact, fallback) = match script
            .kind
            .as_str()
        {
            "intermediate" => {
                let Some(intermediate_id) = &script.intermediate else {
                    continue;
                };
                let (files, bytes) = crate::import_registry::tree_size(
                    &scratch.join("intermediates").join(intermediate_id),
                );
                (
                    SHARED_GROUP.to_owned(),
                    script.purpose.clone(),
                    None,
                    Some(intermediate_id.clone()),
                    None,
                    Fallback {
                        // Present but unverified without a
                        // status entry: Partial, never a
                        // claimed Imported.
                        state: Some(if files > 0 {
                            ScriptState::Partial
                        } else {
                            ScriptState::NotImported
                        }),
                        bytes,
                        files: Some(files),
                        present: files > 0,
                        authoritative: false,
                    },
                )
            }
            "section" => {
                let Some(section_key) = &script.section else {
                    continue;
                };
                // Sections the active game does not support
                // are not offered: importing one is an error.
                if !supported_sections.contains(section_key.as_str()) {
                    continue;
                }
                let part = crate::import_registry::section(section_key);
                let group = part
                    .map(|part| part.group.clone())
                    .unwrap_or_else(|| "Sections".into());
                let label = part
                    .map(|part| part.label.clone())
                    .unwrap_or_else(|| script.purpose.clone());
                let fallback = section_statuses
                    .get(section_key)
                    .map(|state| Fallback {
                        state: Some(match state.status {
                            crate::data_manager::SectionStatus::Imported => ScriptState::Imported,
                            crate::data_manager::SectionStatus::Partial => ScriptState::Partial,
                            crate::data_manager::SectionStatus::NotImported => {
                                ScriptState::NotImported
                            }
                            crate::data_manager::SectionStatus::FailedImport => {
                                ScriptState::FailedImport
                            }
                            crate::data_manager::SectionStatus::Stale => ScriptState::Stale,
                        }),
                        bytes: state.bytes,
                        files: None,
                        present: state.status != crate::data_manager::SectionStatus::NotImported,
                        authoritative: true,
                    })
                    .unwrap_or_default();
                (
                    group,
                    label,
                    Some(section_key.clone()),
                    None,
                    None,
                    fallback,
                )
            }
            "artifact" => {
                let Some(artifact) = default_artifact_ref(&script.id) else {
                    continue;
                };
                let fallback = if script.id == "build_small_caves" {
                    small_caves_fallback(root)
                } else {
                    artifact_statuses
                        .get(&artifact)
                        .map(|status| Fallback {
                            state: Some(if status.failed {
                                ScriptState::FailedImport
                            } else if status.ready {
                                ScriptState::Imported
                            } else if status.present {
                                ScriptState::Partial
                            } else {
                                ScriptState::NotImported
                            }),
                            bytes: if status.bytes > 0 {
                                status.bytes
                            } else if status.present {
                                crate::import_registry::tree_size(&artifact.dir(root)).1
                            } else {
                                0
                            },
                            files: None,
                            present: status.present,
                            authoritative: true,
                        })
                        .unwrap_or_default()
                };
                (
                    ARTIFACT_GROUP.to_owned(),
                    script.purpose.clone(),
                    None,
                    None,
                    Some(artifact),
                    fallback,
                )
            }
            _ => continue,
        };
        let entry = entries.get(&script.id);
        let (state, bytes, files) = derive(script, entry, fallback);
        let entry_message = entry
            .and_then(|entry| {
                entry
                    .get("stale_reason")
                    .and_then(serde_json::Value::as_str)
                    .filter(|reason| !reason.trim().is_empty())
                    .or_else(|| {
                        entry
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .filter(|message| !message.trim().is_empty())
                    })
            })
            .map(str::to_owned);
        let mut aliases = vec![script.purpose.clone()];
        if let Some(key) = &section_key {
            aliases.extend(section_aliases(key));
        }
        if let Some(artifact) = &artifact {
            aliases.extend(artifact_aliases(artifact));
        }
        if let Some(id) = &intermediate_id
            && let Some(intermediate) = registry
                .intermediates
                .iter()
                .find(|intermediate| &intermediate.id == id)
        {
            aliases.push(intermediate.label.clone());
        }
        aliases.sort();
        aliases.dedup();
        rows.push(Row {
            script_id: script.id.clone(),
            label,
            group,
            aliases,
            section_key,
            intermediate_id,
            artifact,
            state,
            bytes,
            files,
            message: entry_message,
            dependents: dependents(&script.id),
            order,
        });
    }
    let total_bytes = rows.iter().map(|row| row.bytes).sum();
    if refreshing && message.is_none() {
        message = Some("Refreshing map artifact sizes…".into());
    }
    Snapshot {
        rows,
        groups: group_order(game),
        total_bytes,
        status_stamp: file_stamp(&status_path),
        refreshing,
        message,
    }
}

/// What the app must do after the menu renders. Intermediate
/// deletes are completed inside the menu; section and artifact
/// deletes route through the existing data manager and profile
/// delete job, and the app calls [`DebugImportMenu::note_deleted`]
/// once the delete is under way.
pub(crate) enum Action {
    Back,
    Import(String),
    DeleteSection {
        script_id: String,
        section_key: String,
    },
    DeleteArtifact {
        script_id: String,
        artifact: atlas_core::map_artifacts::ArtifactRef,
    },
}

/// Fixed widths of the right-aligned Debug Import Menu columns,
/// measured from the longest label each column can show so every
/// row in every group aligns.
#[derive(Clone, Copy, Debug)]
struct RowColumns {
    mixed: f32,
    status: f32,
    size: f32,
    import: f32,
    delete: f32,
}

impl RowColumns {
    /// Columns plus the gaps between them.
    fn total(&self, gap: f32) -> f32 {
        self.mixed + self.status + self.size + self.import + self.delete + gap * 4.0
    }
}

/// Label width when the label and columns share one line, or
/// `None` at narrow widths, where the label takes its own line
/// and the columns right-align beneath it.
fn row_label_width(available: f32, columns: &RowColumns, gap: f32) -> Option<f32> {
    const LABEL_MIN: f32 = 180.0;
    let label = available - gap - columns.total(gap);
    (label >= LABEL_MIN).then_some(label)
}

#[derive(Default)]
pub(crate) struct DebugImportMenu {
    sort: Sort,
    search: String,
    snapshot: Option<Snapshot>,
    confirm_delete: Option<String>,
    message: Option<String>,
    last_refresh: Option<std::time::Instant>,
}

impl DebugImportMenu {
    fn paths(game: atlas_core::Game) -> (PathBuf, PathBuf, PathBuf) {
        let root = crate::storage::data_dir_for(game);
        let state_dir = crate::import_failures::state_dir_for_data(&root);
        let scratch = crate::setup::app_dir().join("import-work").join(game.id());
        (root, scratch, state_dir)
    }

    /// Force the next render to rebuild the snapshot. Called when
    /// the menu opens and when returning from an import job.
    pub(crate) fn refresh(&mut self) {
        self.snapshot = None;
    }

    /// Record a section/artifact delete the app has started:
    /// dependents go stale in the status file immediately (the
    /// safe direction if the delete then fails), and the snapshot
    /// rebuilds.
    pub(crate) fn note_deleted(&mut self, game: atlas_core::Game, script_id: &str) {
        let (_, _, state_dir) = Self::paths(game);
        match mark_deleted(&state_dir, script_id) {
            Ok(_) => {}
            Err(error) => self.message = Some(error),
        }
        self.refresh();
    }

    fn delete_intermediate(&mut self, game: atlas_core::Game, row: &Row) {
        let (_, scratch, state_dir) = Self::paths(game);
        let Some(intermediate_id) = &row.intermediate_id else {
            return;
        };
        let folder = scratch.join("intermediates").join(intermediate_id);
        // Serialise against queued/running imports for this game,
        // the same lock the import queue and section deletes hold.
        let _dataset_guard = crate::setup::dataset_lock(game.id());
        let removed = if folder.is_dir() {
            std::fs::remove_dir_all(&folder)
        } else if folder.exists() {
            std::fs::remove_file(&folder)
        } else {
            Ok(())
        };
        match removed {
            Ok(()) => match mark_deleted(&state_dir, &row.script_id) {
                Ok(dependents) => {
                    self.message = Some(if dependents.is_empty() {
                        format!("Deleted {} ({}).", row.label, row.script_id)
                    } else {
                        format!(
                            "Deleted {} ({}). {} dependent script(s) marked Stale.",
                            row.label,
                            row.script_id,
                            dependents.len()
                        )
                    });
                }
                Err(error) => self.message = Some(error),
            },
            Err(error) => {
                self.message = Some(format!("Could not delete {}: {error}", folder.display()));
            }
        }
        self.refresh();
    }

    fn ensure_snapshot(&mut self, game: atlas_core::Game) {
        let (root, scratch, state_dir) = Self::paths(game);
        let stamp = file_stamp(&status_file_path(&state_dir));
        let stale = match &self.snapshot {
            None => true,
            Some(snapshot) => {
                snapshot.status_stamp != stamp
                    || (snapshot.refreshing
                        && self
                            .last_refresh
                            .is_none_or(|at| at.elapsed() > std::time::Duration::from_millis(500)))
            }
        };
        if stale {
            self.snapshot = Some(build_snapshot(game, &root, &scratch, &state_dir));
            self.last_refresh = Some(std::time::Instant::now());
        }
    }

    /// Render the full-screen menu. `busy` disables Import and
    /// Delete while an import or deletion is already running.
    pub(crate) fn ui(
        &mut self,
        ctx: &egui::Context,
        game: atlas_core::Game,
        busy: bool,
    ) -> Option<Action> {
        self.ensure_snapshot(game);
        let mut action = None;
        let snapshot = self.snapshot.as_ref().expect("snapshot built above");
        let total_bytes = snapshot.total_bytes;
        let all_rows = snapshot.rows.clone();
        let group_names = snapshot.groups.clone();
        let snapshot_message = snapshot.message.clone();
        let refreshing = snapshot.refreshing;
        if refreshing {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_polish::page_header(ui, "Debug Import Menu");
            // Expand/Collapse All overrides every group for this
            // frame only; egui memory keeps the result.
            let mut open_override = None;
            ui.horizontal_wrapped(|ui| {
                if ui.button("Back to Settings").clicked() {
                    action = Some(Action::Back);
                }
                if ui.button("Refresh").clicked() {
                    self.refresh();
                }
                ui.label("Sort");
                crate::ui_polish::button_group(ui, |ui| {
                    ui.selectable_value(&mut self.sort, Sort::Section, "Section")
                        .hover_text_once(
                            "Groups in fixed order, scripts in registry order inside each group.",
                        );
                    ui.selectable_value(&mut self.sort, Sort::Size, "Size")
                        .hover_text_once(
                            "Groups in fixed order, largest actual size first inside each group.",
                        );
                });
                // Searching forces matching groups open below, so
                // Expand/Collapse All is disabled until it clears.
                let searching = !self.search.trim().is_empty();
                crate::ui_polish::expand_collapse_all_enabled(ui, &mut open_override, !searching);
                ui.allocate_ui_with_layout(
                    egui::vec2(300.0, crate::ui_polish::row_height(ui)),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        crate::ui_polish::search_field(ui, &mut self.search, "Search scripts…");
                    },
                );
                if searching {
                    let matches = all_rows
                        .iter()
                        .filter(|row| row_matches(row, &self.search))
                        .count();
                    ui.weak(if matches == 1 {
                        "1 Match".to_owned()
                    } else {
                        format!("{matches} Matches")
                    });
                }
                ui.strong(format!(
                    "Total Size: {}",
                    crate::format::size_bytes(total_bytes)
                ))
                .hover_text_once(format!("{total_bytes} bytes across every script row."));
                ui.weak(game.label());
            });
            let searching = !self.search.trim().is_empty();
            let visible_rows: Vec<Row> = all_rows
                .iter()
                .filter(|row| row_matches(row, &self.search))
                .cloned()
                .collect();
            let groups = sorted_rows(&visible_rows, &group_names, self.sort);
            // Matches are never hidden behind a collapsed group.
            let open_override = if searching { Some(true) } else { open_override };
            if let Some(message) = self.message.clone().or(snapshot_message) {
                ui.colored_label(crate::ui_polish::GOLD(), message);
            }
            ui.add_space(crate::ui_polish::SPACE_SM);
            crate::ui_polish::central_scroll(ui, "debug-import-menu-scroll", |ui| {
                if groups.is_empty() {
                    crate::ui_polish::empty_state(ui, "No Matches");
                }
                for (group, rows) in &groups {
                    let group_bytes: u64 = rows.iter().map(|row| row.bytes).sum();
                    let title = format!("{group} ({})", crate::format::size_bytes(group_bytes));
                    let default_open = group == SHARED_GROUP;
                    let (group_action, _) = crate::ui_polish::collapsing_section_state(
                        ui,
                        &format!("debug-import-{group}"),
                        &title,
                        default_open,
                        open_override,
                        |ui| {
                            let mut group_action = None;
                            for row in rows {
                                if let Some(row_action) = self.row_ui(ui, row, busy) {
                                    group_action = Some(row_action);
                                }
                            }
                            group_action
                        },
                    );
                    if let Some(Some(group_action)) = group_action {
                        action = Some(group_action);
                    }
                }
            });
        });
        if let Some(script_id) = self.confirm_delete.clone() {
            let row = self.snapshot.as_ref().and_then(|snapshot| {
                snapshot
                    .rows
                    .iter()
                    .find(|row| row.script_id == script_id)
                    .cloned()
            });
            if let Some(row) = row {
                let mut confirmed = false;
                let mut cancelled = false;
                crate::ui_polish::dialog_window(
                    ctx,
                    "Delete Script Data?",
                    None,
                    crate::ui_polish::DialogOptions::default().anchor_center(),
                    |ui| {
                        ui.label(format!("Delete {} ({})?", row.label, row.script_id));
                        ui.label(format!(
                            "Actual size: {} ({} bytes).",
                            crate::format::size_bytes(row.bytes),
                            row.bytes
                        ));
                        if !row.dependents.is_empty() {
                            ui.colored_label(
                                crate::ui_polish::GOLD(),
                                format!(
                                    "Mixed State: {} dependent script(s) were built from this data and will be marked Stale.",
                                    row.dependents.len()
                                ),
                            );
                            ui.weak(row.dependents.join(", "));
                        }
                        ui.label("Saved plans, markers and checklists are kept.");
                        crate::ui_polish::button_group(ui, |ui| {
                            if ui.button("Cancel").clicked() {
                                cancelled = true;
                            }
                            let delete = ui
                                .add_enabled(!busy, crate::ui_polish::danger_button("Delete Data"));
                            if busy {
                                delete.disabled_hover_text_once(
                                    "Wait for the current import or deletion to finish.",
                                );
                            } else if delete.clicked() {
                                confirmed = true;
                            }
                        });
                    },
                );
                if cancelled {
                    self.confirm_delete = None;
                } else if confirmed {
                    self.confirm_delete = None;
                    if row.intermediate_id.is_some() {
                        self.delete_intermediate(game, &row);
                    } else if let Some(section_key) = &row.section_key {
                        action = Some(Action::DeleteSection {
                            script_id: row.script_id.clone(),
                            section_key: section_key.clone(),
                        });
                    } else if let Some(artifact) = &row.artifact {
                        action = Some(Action::DeleteArtifact {
                            script_id: row.script_id.clone(),
                            artifact: artifact.clone(),
                        });
                    }
                }
            } else {
                self.confirm_delete = None;
            }
        }
        action
    }

    fn row_ui(&mut self, ui: &mut egui::Ui, row: &Row, busy: bool) -> Option<Action> {
        let mut action = None;
        let name = format!("{} ({})", row.label, row.script_id);
        let hover = match (&row.message, row.files) {
            (Some(message), Some(files)) => format!("{name}\n{files} files\n{message}"),
            (Some(message), None) => format!("{name}\n{message}"),
            (None, Some(files)) => format!("{name}\n{files} files"),
            (None, None) => name.clone(),
        };
        // Fixed right-aligned columns, identical on every row in
        // every group: Mixed State (reserved even when absent),
        // Status, Size, Import/Reimport and Delete. The label is
        // left-aligned and flexes/truncates; at narrow widths it
        // takes its own line and the columns right-align beneath
        // it, so nothing ever needs a horizontal scrollbar.
        let gap = crate::ui_polish::SPACE_SM;
        let columns = RowColumns {
            mixed: crate::ui_polish::button_width(ui, "Mixed State"),
            status: crate::ui_polish::button_width(ui, "Failed Import"),
            size: crate::ui_polish::text_width(ui, "1023.9 GB") + crate::ui_polish::SPACE_XS,
            import: crate::ui_polish::button_width(ui, "Reimport"),
            delete: crate::ui_polish::button_width(ui, "Delete…"),
        };
        let available = ui.available_width().max(0.0);
        let label_width = row_label_width(available, &columns, gap);
        let height = crate::ui_polish::row_height(ui);
        let mut render_columns = |ui: &mut egui::Ui, action: &mut Option<Action>| {
            ui.spacing_mut().item_spacing.x = 0.0;
            // Mixed State column, reserved on every row.
            ui.allocate_ui_with_layout(
                egui::vec2(columns.mixed, height),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    if !row.dependents.is_empty() {
                        crate::ui_polish::badge_hover(
                            ui,
                            "Mixed State",
                            crate::ui_polish::GOLD(),
                            &format!(
                                "Deleting this leaves a mixed state: {} dependent script(s) were built from this data and will be marked Stale: {}.",
                                row.dependents.len(),
                                row.dependents.join(", ")
                            ),
                        );
                    }
                },
            );
            ui.add_space(gap);
            ui.allocate_ui_with_layout(
                egui::vec2(columns.status, height),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    crate::ui_polish::badge(ui, row.state.label(), row.state.color());
                },
            );
            ui.add_space(gap);
            ui.allocate_ui_with_layout(
                egui::vec2(columns.size, height),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.label(crate::format::size_bytes(row.bytes))
                        .hover_text_once(format!("{} bytes", row.bytes));
                },
            );
            ui.add_space(gap);
            let import = ui.add_enabled(
                !busy,
                egui::Button::new(row.import_label()).min_size(egui::vec2(columns.import, height)),
            );
            if busy {
                import
                    .disabled_hover_text_once("Wait for the current import or deletion to finish.");
            } else if import.clicked() {
                *action = Some(Action::Import(row.script_id.clone()));
            }
            ui.add_space(gap);
            let delete = ui.add_enabled(
                !busy && row.deletable(),
                crate::ui_polish::danger_button("Delete…")
                    .min_size(egui::vec2(columns.delete, height)),
            );
            if busy {
                delete
                    .disabled_hover_text_once("Wait for the current import or deletion to finish.");
            } else if !row.deletable() {
                delete.disabled_hover_text_once("Nothing to delete.");
            } else if delete.clicked() {
                self.confirm_delete = Some(row.script_id.clone());
            }
        };
        match label_width {
            Some(label_width) => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.allocate_ui_with_layout(
                        egui::vec2(label_width, height),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            crate::ui_polish::list_label(
                                ui,
                                label_width,
                                egui::RichText::new(&name),
                                &hover,
                            );
                        },
                    );
                    ui.add_space(gap);
                    render_columns(ui, &mut action);
                });
            }
            None => {
                // Narrow: label on its own line, columns
                // right-aligned beneath it (wrapping only when
                // even the columns alone exceed the width).
                crate::ui_polish::list_label(ui, available, egui::RichText::new(&name), &hover);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let indent = (available - columns.total(gap)).max(0.0);
                    if indent > 0.0 {
                        ui.add_space(indent);
                    }
                    render_columns(ui, &mut action);
                });
            }
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "atlas-debug-import-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn shared_dependencies_are_the_fifteen_intermediates() {
        let registry = crate::import_registry::registry();
        assert_eq!(registry.intermediates.len(), 15);
        for intermediate in &registry.intermediates {
            let script = script(&intermediate.script).unwrap();
            assert_eq!(script.kind, "intermediate");
            assert_eq!(
                script.intermediate.as_deref(),
                Some(intermediate.id.as_str())
            );
        }
    }

    #[test]
    fn dependents_follow_inputs_requires_and_artifacts() {
        // asset-exports feeds main-scene-dump, which feeds
        // pda-entries, which feeds the encyclopedia entries script.
        let asset = dependents("prepare_asset_exports");
        for expected in [
            "prepare_main_scene_dump",
            "prepare_pda_entries",
            "extract_encyclopedia_entries",
            "extract_icons",
            "build_grid",
        ] {
            assert!(
                asset.contains(&expected.to_owned()),
                "{expected} in {asset:?}"
            );
        }
        assert!(!asset.contains(&"prepare_asset_exports".to_owned()));
        // Section requires: icons need recipes, world needs sites.
        assert!(dependents("extract_recipes").contains(&"extract_icons".to_owned()));
        assert!(dependents("extract_sites").contains(&"assemble_map_objects".to_owned()));
        assert!(dependents("extract_item_data").contains(&"assemble_map_objects".to_owned()));
        // Artifact edges.
        assert_eq!(dependents("sample_mapping"), Vec::<String>::new());
        assert!(dependents("extract_palette").contains(&"sample_mapping".to_owned()));
        assert!(dependents("build_grid").contains(&"build_mesh_depth".to_owned()));
        assert!(dependents("build_grid").contains(&"build_small_caves".to_owned()));
        assert!(dependents("build_small_caves").contains(&"build_grid".to_owned()));
        // A leaf section has no dependents and no warning tag.
        assert!(dependents("extract_icons").is_empty());
    }

    #[test]
    fn mark_deleted_marks_dependents_stale_atomically() {
        let dir = temp_dir("mark");
        let path = status_file_path(&dir);
        std::fs::write(
            &path,
            serde_json::json!({
                "format_version": 1,
                "custom": "kept",
                "scripts": {
                    "prepare_asset_exports": {"state": "imported", "bytes": 10, "files": 2, "code_fingerprint": "abc"},
                    "prepare_main_scene_dump": {"state": "imported", "bytes": 5, "files": 1},
                    "extract_icons": {"state": "not-imported", "bytes": 0, "files": 0}
                }
            })
            .to_string(),
        )
        .unwrap();
        let marked = mark_deleted(&dir, "prepare_asset_exports").unwrap();
        assert!(marked.contains(&"prepare_main_scene_dump".to_owned()));
        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["custom"], "kept");
        assert_eq!(document["format_version"], 1);
        let deleted = &document["scripts"]["prepare_asset_exports"];
        assert_eq!(deleted["state"], "not-imported");
        assert_eq!(deleted["bytes"], 0);
        assert_eq!(deleted["code_fingerprint"], "abc");
        let dependent = &document["scripts"]["prepare_main_scene_dump"];
        assert_eq!(dependent["state"], "stale");
        assert!(
            dependent["stale_reason"]
                .as_str()
                .unwrap()
                .contains("prepare_asset_exports")
        );
        // Never-imported dependents stay not-imported.
        assert_eq!(
            document["scripts"]["extract_icons"]["state"],
            "not-imported"
        );
        // No temporary file is left behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mark_deleted_creates_a_fresh_status_file() {
        let dir = temp_dir("fresh");
        mark_deleted(&dir, "extract_recipes").unwrap();
        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(status_file_path(&dir)).unwrap())
                .unwrap();
        assert_eq!(document["format_version"], 1);
        assert_eq!(
            document["scripts"]["extract_recipes"]["state"],
            "not-imported"
        );
        assert_eq!(document["scripts"]["extract_icons"]["state"], "stale");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn derive_prefers_status_then_fallback_and_flags_fingerprint() {
        let script = script("extract_recipes").unwrap();
        let present = Fallback {
            state: Some(ScriptState::Imported),
            bytes: 100,
            files: Some(3),
            present: true,
            authoritative: true,
        };
        // No entry: the fallback decides, with measured bytes.
        assert_eq!(
            derive(script, None, present),
            (ScriptState::Imported, 100, Some(3))
        );
        // Matching fingerprint: imported, measured bytes win.
        let entry = serde_json::json!({
            "state": "imported", "bytes": 90, "files": 2,
            "code_fingerprint": script.code_fingerprint,
        });
        assert_eq!(
            derive(script, Some(&entry), present),
            (ScriptState::Imported, 100, Some(3))
        );
        // Fingerprint mismatch: Stale.
        let entry = serde_json::json!({
            "state": "imported", "bytes": 90, "files": 2,
            "code_fingerprint": "different",
        });
        assert_eq!(derive(script, Some(&entry), present).0, ScriptState::Stale);
        // Recorded stale reason: Stale.
        let entry = serde_json::json!({
            "state": "imported", "bytes": 90, "stale_reason": "Dependency deleted.",
        });
        assert_eq!(derive(script, Some(&entry), present).0, ScriptState::Stale);
        // Measured absence overrides an imported entry.
        let absent = Fallback {
            state: Some(ScriptState::NotImported),
            bytes: 0,
            files: Some(0),
            present: false,
            authoritative: true,
        };
        let entry = serde_json::json!({"state": "imported", "bytes": 90, "files": 2});
        assert_eq!(
            derive(script, Some(&entry), absent),
            (ScriptState::NotImported, 0, Some(0))
        );
        // Stale with nothing on disk reads as Not Imported.
        let entry = serde_json::json!({"state": "stale", "bytes": 0, "files": 0});
        let unknown = Fallback::default();
        assert_eq!(
            derive(script, Some(&entry), unknown).0,
            ScriptState::NotImported
        );
        // Missing entry fingerprint on present data: Stale.
        let entry = serde_json::json!({"state": "imported", "bytes": 90, "files": 2});
        assert_eq!(derive(script, Some(&entry), present).0, ScriptState::Stale);
        // An authoritative non-Imported fallback overrides an
        // entry claiming Imported, even with a matching
        // fingerprint.
        let stale_fallback = Fallback {
            state: Some(ScriptState::Stale),
            ..present
        };
        let entry = serde_json::json!({
            "state": "imported", "bytes": 90, "files": 2,
            "code_fingerprint": script.code_fingerprint,
        });
        assert_eq!(
            derive(script, Some(&entry), stale_fallback).0,
            ScriptState::Stale
        );
        // A presence-only Partial fallback (intermediates) does
        // not demote a verified entry.
        let presence_only = Fallback {
            state: Some(ScriptState::Partial),
            authoritative: false,
            ..present
        };
        assert_eq!(
            derive(script, Some(&entry), presence_only).0,
            ScriptState::Imported
        );
        // Entry bytes are used when nothing was measured.
        let entry = serde_json::json!({
            "state": "partial", "bytes": 42, "files": 1,
            "code_fingerprint": script.code_fingerprint,
        });
        assert_eq!(
            derive(script, Some(&entry), unknown),
            (ScriptState::Partial, 42, Some(1))
        );
    }

    fn row(script_id: &str, group: &str, bytes: u64, order: usize) -> Row {
        Row {
            script_id: script_id.into(),
            label: script_id.into(),
            group: group.into(),
            aliases: Vec::new(),
            section_key: None,
            intermediate_id: None,
            artifact: None,
            state: ScriptState::Imported,
            bytes,
            files: None,
            message: None,
            dependents: Vec::new(),
            order,
        }
    }

    #[test]
    fn sort_keeps_groups_fixed_and_orders_inside_them() {
        let rows = vec![
            row("b", "Map", 10, 1),
            row("a", "Map", 30, 0),
            row("c", SHARED_GROUP, 5, 2),
            row("d", "Map", 30, 3),
        ];
        let groups = vec![SHARED_GROUP.to_owned(), "Map".to_owned()];
        let section = sorted_rows(&rows, &groups, Sort::Section);
        assert_eq!(section[0].0, SHARED_GROUP);
        assert_eq!(
            section[1]
                .1
                .iter()
                .map(|row| row.script_id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "d"]
        );
        let size = sorted_rows(&rows, &groups, Sort::Size);
        assert_eq!(size[0].0, SHARED_GROUP);
        // Largest first; the 30-byte tie keeps registry order.
        assert_eq!(
            size[1]
                .1
                .iter()
                .map(|row| row.script_id.as_str())
                .collect::<Vec<_>>(),
            ["a", "d", "b"]
        );
    }

    #[test]
    fn rows_are_complete_for_both_games_and_search_finds_item_data() {
        for game in [atlas_core::Game::Subnautica, atlas_core::Game::BelowZero] {
            let dir = temp_dir(game.id());
            let snapshot = build_snapshot(game, &dir, &dir, &dir);
            // Every supported section has exactly one row.
            let mut section_keys: Vec<&str> = snapshot
                .rows
                .iter()
                .filter_map(|row| row.section_key.as_deref())
                .collect();
            section_keys.sort_unstable();
            let mut supported: Vec<&str> = crate::data_manager::parts_for(game)
                .iter()
                .map(|part| part.key.as_str())
                .collect();
            supported.sort_unstable();
            assert_eq!(section_keys, supported, "{}", game.id());
            // All fifteen intermediates and every artifact script.
            assert_eq!(
                snapshot
                    .rows
                    .iter()
                    .filter(|row| row.intermediate_id.is_some())
                    .count(),
                15,
                "{}",
                game.id()
            );
            let artifact_scripts = crate::import_registry::registry()
                .scripts
                .iter()
                .filter(|script| script.kind == "artifact")
                .count();
            assert_eq!(
                snapshot
                    .rows
                    .iter()
                    .filter(|row| row.artifact.is_some())
                    .count(),
                artifact_scripts,
                "{}",
                game.id()
            );
            // Subnautica-only sections are absent for Below Zero.
            let has_lifepod = snapshot
                .rows
                .iter()
                .any(|row| row.section_key.as_deref() == Some("lifepod"));
            assert_eq!(
                has_lifepod,
                game == atlas_core::Game::Subnautica,
                "{}",
                game.id()
            );
            // Item Properties and Filters is findable by its
            // label, section key, script id and Import Data names.
            let item_data = snapshot
                .rows
                .iter()
                .find(|row| row.script_id == "extract_item_data")
                .unwrap();
            assert_eq!(item_data.group, "Map");
            for query in [
                "Item Properties and Filters",
                "item-data",
                "extract_item_data",
                "Map Objects",
                "Map Features",
            ] {
                assert!(row_matches(item_data, query), "{query} for {}", game.id());
            }
            assert!(!row_matches(item_data, "Crafting"));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn row_columns_right_align_and_stack_at_narrow_widths() {
        let columns = RowColumns {
            mixed: 90.0,
            status: 110.0,
            size: 80.0,
            import: 90.0,
            delete: 80.0,
        };
        let gap = 8.0;
        // Wide: label flexes, columns keep their fixed total and
        // the row exactly fills the available width.
        let label = row_label_width(1000.0, &columns, gap).unwrap();
        assert_eq!(label + gap + columns.total(gap), 1000.0);
        // The label never squeezes below its minimum: below that
        // the row stacks instead of scrolling horizontally.
        let threshold = 180.0 + gap + columns.total(gap);
        assert_eq!(row_label_width(threshold, &columns, gap), Some(180.0));
        assert_eq!(row_label_width(threshold - 1.0, &columns, gap), None);
        assert_eq!(row_label_width(320.0, &columns, gap), None);
    }

    #[test]
    fn default_artifact_refs_are_exact() {
        use atlas_core::map_artifacts::ArtifactKind;
        let palette = default_artifact_ref("extract_palette").unwrap();
        assert_eq!(palette.kind, ArtifactKind::Palette);
        let grid = default_artifact_ref("build_grid").unwrap();
        assert_eq!(
            (grid.kind, grid.id.as_str()),
            (ArtifactKind::Grid, "full-1m")
        );
        assert_eq!(default_artifact_ref("build_small_caves").unwrap(), grid);
        let mesh = default_artifact_ref("build_mesh").unwrap();
        assert_eq!(
            (mesh.kind, mesh.id.as_str()),
            (ArtifactKind::Mesh, "full-1m")
        );
        let mapping = default_artifact_ref("sample_mapping").unwrap();
        assert_eq!(
            (mapping.kind, mapping.id.as_str()),
            (ArtifactKind::Mapping, "full-1m")
        );
        let depth = default_artifact_ref("build_mesh_depth").unwrap();
        assert_eq!(depth.kind, ArtifactKind::MeshDepth);
        assert_eq!(depth.id, "full-1m");
        assert_eq!(depth.grid_id.as_deref(), Some("full-1m"));
        assert!(default_artifact_ref("extract_recipes").is_none());
    }
}
